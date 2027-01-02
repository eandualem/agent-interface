# Architecture

Agent Interface is a native desktop client for tmux. The app owns the window
and saved arrangement; tmux owns sessions and their processes. Terminals are
drawn with GPUI, using Ghostty's terminal core to interpret output. Terminals never use a web view. HTML Documents use an isolated system
webview; the app runs no daemon.

## No arbitrary caps

For each limit we add or keep, record what resource or interface constrains us,
what would fail, and how we determined the threshold, backed by measurement
method and results or an external specification. Assumed generosity, stated
intent, or a passing boundary test alone never justifies a number. Challenge
arbitrary caps across every surface, including chat input and output lengths,
discussion threads, responses, plans, decisions, sheets, transcripts, documents,
and transport frames.

Stream data with backpressure to bound memory in flight while allowing the full
transfer to finish. Page by cursor and return at least one complete record when
data remains. Link large assets separately. A preview must offer access to the
original, and an evicted cache entry must be reloadable. Rendering an entire
interactive HTML document can strain memory, but that alone gives no evidence
for a specific byte limit.

Apply OS and service limits only at the adapter that needs them. Explain
refusals and keep the draft editable whenever safe. For example, `NameField`
filters characters without limiting the length of typed or pasted text. Treat
unmeasured limits as technical debt.

## Processes and connections

A **library** is a directory containing `layouts.db`. It stores workspaces,
tabs and split layouts. Each leaf in a layout either opens an ordinary shell
on the library's persistent tmux server, attaches to a local session, or opens a profile agent terminal stream.
An empty leaf starts no shell.

An ordinary shell that is zsh, bash or fish also defines `claude`, `codex`,
`opencode` and `agy` as shell functions, loaded after the person's own start-up files from
`shell-guard/` beside the library's tmux socket. Typed at a terminal, each one
asks whether to start an Agent Interface Core agent (`agent-interface start`) instead of an
unmanaged session; inside an agent's session (`AGENT_INTERFACE_CORE_AGENT`), from a script
or pipe, or without the `agent-interface` program, it runs the program as typed. A
function of the same name from the person's own files is left in place. zsh
reads the files through `ZDOTDIR`, which they unset again so the person's own
files come from their home or the `ZDOTDIR` their `~/.zshenv` sets, and
defines the functions at its first prompt. A `ZDOTDIR` set in the system's
`zshenv` replaces the app's before zsh reads it, so such a shell starts without
the guard and runs the programs as typed. fish reads them with `-C`
(`--init-command`). bash starts with `--rcfile`, which reads the login start-up
files as `bash -l` would, because macOS's bash 3.2 ignores `ENV` in POSIX mode.
The shell then reports itself as not a login shell and does not read
`~/.bash_logout`, and where bash was built to read `/etc/bash.bashrc`, as on
Debian and Ubuntu, that file runs a second time from `/etc/profile`. Other
shells start unchanged. Profile workspaces' shells belong to the Agent Interface Core
service.

Local terminals connect on first display and retain their control-mode clients (`tmux -C`)
when tabs or workspaces change. The owning native window keeps each connection
until its target is removed or replaced, the library changes, or the window
closes. Hidden terminals continue consuming output, preserving their state at
the cost of retaining their workers and scrollback. A saved Detach action clears
the pane’s attachment or view and returns the same pane to its chooser, including
ordinary terminals. The ordinary shell remains available to reopen. Detach never
sends a session-termination command, and neither do Close Pane and Close Tab outside a
profile's workspace; in one, they end the profile's shells of the closed panes (see
the bound shells below). Closing the final pane closes
its tab. An attached session retains its own lifetime policy, including tmux's
`destroy-unattached` option.

A displayed terminal, profile agent or ordinary shell, declares the native viewport dimensions, so a narrow tile reflows at its own width. When a profile agent is hidden or detached, its control client withdraws using the session’s configured default dimensions, at least 80 columns, so a background prompt stays usable. tmux applies its window sizing policy if other clients are present. Hidden
clients keep their connections with `ignore-size`; their next paint restores
sizing participation at the current viewport dimensions. Resizing a viewport can
change the geometry seen by other clients of the same window. With tmux's default
`window-size latest` the client used last decides, and tmux counts neither a control
client's size nor its keys as use, only a change of session: so a declaration first
switches the client to the session it is already in, with `-E`, as without it tmux
takes the variables this client lacks out of the session's environment. A view whose
session another client has sized since, in another window or on another machine,
declares its size again when it is used: a key, a paste, the wheel or a click that
half a second later has not become a double click
(`TerminalView::take_size_back`), or its window coming to the front while the view has
the keys (`declare_size_again`). Use asks at most once a second while the session
keeps a size, and not while text is selected, which a new size clears. tmux counts the
switch only for the session's current window: a leaf showing another one of its
windows keeps the size that window has while other clients are there. For a remote
terminal the same size is sent to Agent Interface Core again, which sizes the
session on the agent's machine. Choosing a tmux
window within an attachment is local to that native leaf; it does not switch
another client's selected window.

For a remote agent, the roster and new-pane chooser use the agent's machine ID
and the verified profile's local machine ID to select the transport. The layout
retains the agent name and profile ID. Before each open, the client verifies that
the service still serves that profile on that machine. The profile home resolves
the agent's current machine.
When a roster read places a pane's agent elsewhere than its attachment says,
each window saves the attachment that reaches it there and points the open
terminal at it. That terminal keeps its last screen until the next session
opens. The move is no new input, so whichever window saved it, the keys stay
where they are in the tab. A session that still runs is never taken away: the
first read after its end decides. An open terminal follows only the
registration it was attached to, or was opened for; a saved pane that has had no
terminal since the app started knows its agent by name alone, as the layout saves
no registration. All windows share
the saved attachment, so a pane moves only if every window with a terminal for
it, or a note of the agent that it is to open (`expected_agents`), allows it by these
rules, and by name alone only if none has either. Shells,
sign-ins, run views and sessions on another tmux server stay where they are.
The roster crate authenticates the Unix peer and upgrades a profile-scoped
HTTP request to `agent-interface-terminal-v1`. The service grants watch or type access.
A reader decodes bounded newline-delimited JSON frames and preserves output bytes
across frame boundaries. A separate worker owns one Ghostty engine and publishes
screen updates to the same native grid used for local terminals.

Older layout readers retain the agent name with a directory as its socket field,
so replacing or detaching it clears the stream target. A service that restarted
since still has the binding: its panes stay, and a remote one opens again.
Another profile or machine behind the socket makes each workspace that shared
the binding resolve it again, which closes their panes. So does **Open again**
after the service refused the check, but not while it is only down.
A service that comes back on another socket leaves the binding asking the old
one. Once the roster is reported as not answering, the workspace's menu offers
**Change profile…**, and choosing the same profile there binds the workspace to
the connection the picker has just verified. Its panes close only if that is
another machine or socket than theirs, not because the service restarted.
Hiding a remote pane pauses its view. A buffer overrun triggers a full repaint.
Core repaints the screen alone, so the worker takes the newest 10,000 lines above
it out of the old engine as terminal output and writes them into the new one before the
repaint, whose leading reset it leaves out. A person who had scrolled up sees
the same lines again, or the oldest one kept, or the live end if the width
changed. Lines that passed
during the loss are missing, and so are those that meanwhile scrolled off the
pane's own screen or that a lower screen pushed up, up to one screen. Links and
underline colours of older lines are lost.
A repaint of which a shown pane gets nothing for 15 seconds, or a
write the host does not take in time, counts as a lost connection. Each piece of
the repaint, and showing the pane again, starts that time anew. Typed input
waits 15 seconds of its own and is then refused while the repaint goes on, so
that it never arrives long after it was typed.
A stream that opens again sends its whole screen before anything else, which on
a slow link takes seconds. The pane asks for it at the size its last session had,
as Core repaints nothing after a resize; a first open asks for the size its pane
was just painted at, or for 80 x 24 if that is not shown or is being moved.
The new view shows the last one's screen until then,
at its size, and the terminal holds what is typed. The lines above the screen
come along as after an overrun: the last worker leaves them behind when its stream
ends, and the new one takes up nothing of its own before the pane has handed them
over or said that there are none. The last screen is not the
session's own: nothing selected in it is kept, and the first screen is reported
only once the session has sent one. Once the last session is known to be over
(its process exited, an open found none, or the agent stopped, restarted, moved
or gave its name to another), the next one is another program: its view gets no
older lines, and stays blank and refuses keys until its own screen is there. The
pane knows its agent's registration over every session, and the machine of the last
screen for as long as it shows that, also if a session ends before a roster was read.
A watch grant keeps the host's grid dimensions. Only a typing grant permits
encoded input and resize requests. Closing the pane detaches the socket. A
refusal, or an end that waits for a person, leaves the reason and an explicit
reopen action in the pane. While the pane opens its session again by itself, and
after its agent's process exited until the roster has been read again, it keeps
its last screen and says only that it reconnects (`terminal/calm.rs`).
An agent on another machine than the home may be listed as stopped although
nobody knows: after a restart the home lists each of them so, with `default` as
the source, until its machine has reported it, and of a machine out of reach it
lists what it last heard. `silence.rs` decides for `LiveAgents` what such a read is
worth. Said by any other source, the agent has stopped. By `default`, it has only
once its machine's `last_seen` differs from the one in the first read that listed
it so (while the machines could never be read, it has not), and 65 seconds have
passed: the machine is also heard from when it connects or has news of one agent,
and reports them all once a minute. A failed read begins
that wait anew. What is proven stays until the agent runs or is on another
machine, its own is out of reach, or the roster is reported unavailable. Until
then a pane shows no stopped card, says why nothing is known, and goes on
opening the terminal. A home may also list such an agent as `unknown` with `online`
false until its machine has reported it: that is read the same way. With `online`
true the machine reported a session and cannot tell its state, so it is only unknown.
`agent.state` in the stream has no `online`; it comes of a report, so the roster then
has the agent online unless the state is `offline`, and drops the source `default`.
Plans, the card of what an agent is on, Team and an agent's menu ask
`LiveAgents::known`, which gives such an agent the state unknown and the pane's
words for why (`Silence::words`), so none of them calls it stopped. Only the menu may
offer to start it, where `LiveAgents::unheard` says so: the home itself lists the agent
as `unknown` with `online` false, and its machine is connected (`Silences::connected`).
That can last, and the home may list an agent of its own so too, for which there is no
`Silence`: the menu, and its pane once tmux says that there is no such session, then say
`silence::UNHEARD`. While Core says that the tmux server and the tmux program on its
computer do not fit together (`BoundRosterUpdate::tmux_mismatch`), a start there could not
see whether the agent runs, so `LiveAgents::may_start_unheard` leaves it out for the agents
of that computer; one that is `offline` keeps it. The agents panel alone shows the sentence,
as Core wrote it (`sidebar/tmux_line.rs`); nothing compares its text.
The panel measures that sentence or the connection notice that replaces the
list while Core is unavailable. Its last drawn height sets the space the
panel reserves, including when a narrower panel makes the text wrap.
A state that Core marks as stale stays as it is, with those words beside it
only while the home lists the agent's machine as offline: an old report can also be
the agent's own. An agent's card reads one registration itself; `LiveAgents::judged`
gives its state the same reading, but only while the roster has that registration under
the name, and a change of the roster alone draws the card anew. While the roster has
another registration under the name, the card offers no Resume, Start, Restart or Stop:
Core would refuse them, and an older one, which can't check a start, would start that
other agent. The agents panel and a new pane's
list place, fold, order and count each agent by the home's state, and take only its mark
and its word from `known`. `LiveAgents::offline` alone says which agents are offline:
those the home calls so, without the ones a swarm brought. Jump and a new pane find them
once something is typed, after all that run, with their mark and word from `known`. A new
pane lists an agent of this computer otherwise only while it has a session. There an
offline agent with anything under it, such as its swarm, stays among those that run.
At the profile's home, a stream that ends with `access_ended` is opened again by
itself, like a lost connection: Core sends that reason when the right was taken
away, but also when a grant's renewal came too late. Core decides afresh at each
open, so a right that is gone is refused there, and the pane shows that refusal
and stops. A machine that is stopping also ends its terminals with that reason,
and refuses an open with `machine_removed` until it is down. The home is never
removed, so there it means that the agent's machine is out of reach, and the pane
goes on trying. Any other machine that hears it from the home ends all its agents
and leaves the profile. So on those a pane whose access ended waits for **Open
again**. The app keeps that for the terminal, by its profile's ID and its session
(`terminal/waiting.rs`), until it quits: another pane, a new window or a profile
resolved again opens nothing either and says the same, until a person presses
**Open again** in one of its panes or starts its agent there. An open already on
its way in another pane or window when the access ended still goes out, and only
the read of the home stands before it: `Connection::open_terminal`, the only place
that asks for a terminal, first reads `GET /api/status/services`, which only the
home answers. Only once it has does it ask; until then the home counts as out of
reach, and the pane tries again later. An old home that is stopping ends its
terminals first and refuses that read soon after, so this makes such an open
unlikely, not impossible. From 0.5.6 on a home that is stopping says so and removes
nobody. The same read gives the home's version, and once that is 0.5.6 or newer the
connection and its clones (`profiles/answers.rs`) ask for every later terminal
without it. Whether this machine is the home is what `GET /api/profile` says in
`home` at the check before the open.
Told `machine_removed` away from the home, the client then reads `GET /api/agents`
and compares the agent's machine there with the home that `GET /api/status/services`
names. Only if both are known and differ was it the agent's machine that is stopping,
and the pane goes on trying as at the home. Otherwise, and for every run view, the
refusal is final.
An open answered with 502, 503 or 504 found the home or the agent's machine out of
reach or too slow, and is tried again. One answered with 500 failed in the service
itself, as while its database is away: it is tried again too, with the same growing
wait, and after five in a row the pane also says what the service said, with
**Open again**, until one opens. Any other outcome starts that count anew.
Once a roster read after the agent's process exited, or after an open found no
session, lists the same registration running, the pane opens again by itself, and
goes on trying while the agent has no session yet. A pane takes its agent's
registration once per attached session. While the roster lists another one under
the name, no pane, local or remote, opens by itself: it says so, and only a
person's **Open again** goes to the agent that has the name now. While it lists
nobody under the name, a session found under it may be that of an agent not listed
yet, so a pane that knows its registration leaves that one to a person too, unless
Core has checked whose it is.
A person opens the agent whose row they pressed, or none. The row's registration
goes with the press: in `AgentTarget` from the sidebar, an agent's menu and Jump, in
`NewPaneEvent::Remote` from the finder, whose rows are chosen by it too, and for a
swarm's tab as the roster gives it at the press. A pane gets its terminal only once
its save has landed, or its tab is shown, so `Browser::expected_agents` holds the
registration until then, by pane and for the attachment it was chosen with. The
terminals that a profile resolved again drops leave there what they go by, for the
next ones: their registration, or that a person opened whoever has the name, or that
only a person opens the next session, which a new terminal says at once and asks for
nothing. A swarm's tab that is there already is given only what the press named, so
a pane beside the swarm keeps its agent.
A row without a registration, a run's view and a pane of the saved layout that no row
led to name none, and local panes attach over tmux by the name.
The roster may be older than the open. So a remote open always carries the
registration that its pane knows (`expected_registration_id`). Core then
opens nothing for another agent, nor when nobody has the name, and answers 409
`registration_changed`. The pane says that its agent is no longer registered under
the name, and names another agent only while a roster lists one. It opens by itself
only once a roster lists its own agent under the name again, as after a rename and
back, whatever state that gives the agent: Core checks the open and says the rest. A
roster read before the refusal still lists that agent, so the pane remembers the
registration refused (`LiveTerminal::refused`) until a roster lists someone else or
nobody, or a read begun after the refusal lists the agent. Until then no card offers
to start a stopped agent, as the roster that lists it is the older one and a joined
machine's service starts whoever has the name. A person's **Open again** meanwhile goes
by the name alone, and drops an open of the agent before that is still under way. The
pane never does so by itself, whatever Core refused. If it loses a session that a
person opened so before a roster named its agent (`Unnamed`), the name can be a third
agent's, and only a person opens the next one. `blocks_an_open` is the one answer that the retry, the
roster reads and a move ask for. A session that Core has checked (`Stream::checked`)
is shown whatever the roster lists, as that is older: an agent just registered may
not be in it yet. When the pane opened without a known registration (for example
restored from a saved layout), the session opens by name; the post-open check drops
a mismatch only once the pane knows a registration, and what it drops is left to a
person in the same way.

Run views use the same saved attachment fields. Local views stay on the
profile's tmux socket. A remote view stores the profile ID and the exact
`run-<id>` session Core advertised. Before each remote open, including
restore and retry, the roster client rereads `GET /api/runs/{id}` and
checks that the view still belongs to that run. Core resolves the host and
checks placement. Desktop accepts only a matching `watch` grant and keeps
the host's grid size. Connection loss and, at the home, an ended grant use the
terminal retry timer. An open that Core refuses needs an explicit reopen, except
for a `machine_removed` told to the home, which is tried again as for an agent's
terminal. A 503 with the code `unavailable` may mean that the machine knows no such
views, or that the open took too long. It is final for a view that its pane has not
shown yet, and counts like a 500 after that. An expired view stays ended.

### The app's own tmux

`crates/tmux/src/own.rs` has the choice of the tmux program and the way the
app's own gets to its place. `tmux_binary` looks on `PATH`, then on macOS in the
folders of Homebrew, MacPorts and Nix, which an app opened from the Dock does not
have on its `PATH`, then at `~/.local/lib/agent-interface-tools/tmux`, and takes
the first of 3.4 or newer. If none is, it takes the first it found, and whoever
uses that one says what is wrong with it. A person's own tmux, if it is the only
one here, is taken without a question. Otherwise each is asked with `-V` and has
15 seconds, since macOS checks a file at its first start. A good answer holds as long as the file keeps its path, inode and
modification time. Any other answer, or none, is asked for again after 30
seconds, because a version manager's shim stays the same file while the tmux
behind it changes. Whoever creates or recovers a shell asks before taking a lock
file that other windows wait for. Opening a library does not ask in advance, so
its first content waits for no tmux; only one without a record whose shells may
still run asks, and then under the lock.

At each start, once the Terms are accepted, a worker calls `bring` with the
tmux of the running bundle. A person whose own tmux is new enough keeps it, and
nothing is written. Otherwise, under a lock on the folder, the app writes its
file beside the place, runs it, and renames it there; it never writes into the
present file. The bytes are written anew, since a copy by the system would take
the mark of a download along. A present one of another version is kept as
`tmux-VERSION`, because a running server only talks to a client close to its
own version. A present one that gives no answer in time stops all of it until
the next start: its version is unknown, and a server may still need it. A link
in the place counts as no tmux and is replaced. What fails leaves the present
file as it was and is logged; [first run](#first-run-setup) also puts it on its
screen. A build without `Helpers/tmux`, such as `cargo run` or a Linux package,
brings nothing.

`tmux_binary` is for starting a server. One that runs already gets its tmux from
`crates/tmux/src/server.rs`, because an update of tmux leaves the server as it
was, and a client gets into a server only close to its own version. Without the
folder `agent-interface-tools` it is that of `tmux_binary`, without a question.
With it, the newest tmux here asks the server for its version, for up to three
seconds, and the tmux of exactly that version is used. Else it is the next older
one, if the server answers it, or the next newer one: a server drops an older
tmux unheard or fits it, which shows at once, while a newer one is always
answered and may still not get in. All of the person's own, the app's and the
kept ones count. The choice is remembered for
as long as the socket keeps its device, inode and modification time and the
chosen file is the same. A socket nobody listens on has no server.

Where a tmux and a server lie on different sides of tmux 3.6, one of two things
happens. A server older than the client answers every command and even lists the
control client, but that never says a byte, so `connect` takes a client for
attached only once it is listed and has said something. If the client is still
silent after three seconds, though listed, the same tmux asks for the
server's version. A server newer than the client drops each command unheard. Both
rule out that tmux when the versions differ, with all that are further from the
server's version on the same side. Once none is left, that is an error of its own
(`server::mismatched`). The next opening says it at once, and only a new or
changed file is tried. A client that ended by itself or was never listed, or a
server too busy to answer, is not remembered. The error passes unchanged through session discovery and the start of
a shell. Once it is known, no shell is started on such a server; the first pane
after the app's start can still start one. A local agent's pane shows
Core's sentence on its tmux (`tmux_mismatch`) instead, while there is one.

## Crate boundaries

| Crate | Responsibility |
| --- | --- |
| `core` | Workspace, tab and split models; validation; local navigation; three-way merge rules; shared `TERMS_VERSION` constant |
| `store` | Initializing, reading and transactionally saving schema-v2 `layouts.db` files |
| `tmux` | Server discovery and validation, control-mode protocol, pane capture, recovery and input commands |
| `term` | Terminal engine ownership, input encoding and owned display snapshots |
| `roster` | Agent Interface Core profile discovery and handshake, roster and SSE streaming, remote terminals, pane and quick views, conversations, sheets, videos, review records and stop requests, setup/join, peer sharing, Pro status, and explicit user feedback and access changes through bounded local requests |
| `code` | Safe read-only Git execution, deadlines and cancellation, and local repository reads; no GPUI |
| `code-text` | The text of one working file: reading it below its worktree without following links, writing it back without losing what another program wrote, holding every byte of it through edits that move the reader's place and the cursor along, taking the person's own edits back and doing them again step by step, also past what an agent wrote in other lines since, moving the cursor by characters, words, lines and screen lines, putting text in and deleting it there, closing its brackets, and its quotes where they are not in a string or comment, moving, copying, joining and commenting whole lines, saying what becomes of unsaved text when another program writes the file or a save ends, keeping it when the file is left and in a form that can be stored, indenting its lines as the file does, comparing its lines and words with the base text, colouring it and finding its definitions line by line, also the code in a fence of Markdown in the language that the fence names, keeping both through edits while the background reads on, estimating the columns of long lines, breaking a line to fit a view, stepping over the screen lines that gives and finding those in the view, and which line stands on which row when unchanged lines are folded away, the place a reader is at, and where a cursor can stand in shaped text; no GPUI, no Git, and of the project's crates only `native-fs`, on macOS |
| `native-fs` | Safe descriptor-based native filesystem checks, reading, setting and clearing a file's access list on macOS, telling which files and folders changed there (`fsevents`), and child signal-mask reset; narrowly scoped Darwin ACL, FSEvents and signal-mask FFI, no application state |
| `webview-host` | What embedding a document's web view needs from the system: borrowed XCB-to-Xlib window-handle adaptation on Linux; the `WKWebView`'s configuration, picture-in-picture, rounded corners and picture, and a window's least size, on macOS; no application state or process ownership |
| `app` | Native windows, input routing, storage and terminal workers, and integration between the other crates |
| `install` | The installer's `core-install` commands: verify an Agent Interface Core release and put Agent Interface Core in place; no app state |
| `release` | Vendored from Agent Interface Core. Verifies a Core release's signed manifest, version and archive digest |

`app` connects the product crates. `store` also depends on `core`, `install`
on `release`, and on macOS `code` and `code-text` on `native-fs`; the other
product libraries do not depend on one another. `install` has no GPUI, so the installer tests build it alone. GPUI
stays inside `app` and terminal-engine types stay inside `term`. The
dependency constraints are encoded in [`deny.toml`](deny.toml).

Development-only crates are separate: `test-support` provides disposable tmux
fixtures, HTTP-over-Unix-socket stand-ins (`unix_http`), and trial environment
guards (used as a dev-dependency by `tmux`, `roster`, and `app`, and as a
regular dependency by `bench`), while `bench` runs measurements using `tmux`
and `term`, builds the stress test's libraries with `core` and writes them
through `store` so they pass the app's own schema checks.

Pane rearrangement lives in `app::desktop::pane_drag`; `core` moves an existing
leaf within its tab and collapses its previous parent. While a pane is dragged
it follows the pointer, and the others are drawn in the arrangement a release
would save. The pointer is read against the tab without the dragged pane, so
the moving preview never changes what the pointer is over.
`app::desktop::pane_motion` places every pane at a rectangle that eases toward
its place in the previewed tree, and keeps doing so after release until all
have arrived; then the split layout draws them again. Terminals keep the size
they last declared to tmux throughout and scale what they show, so pointer
motion does not resize sessions: each declares its new size once, when the
panes have settled. On release, the existing save worker commits the detached
tree. Carrying a pane over another tab's row in the sidebar selects that tab
and continues the gesture there: the detached layout moves the leaf to that
tab's right with `core`'s tab-to-tab move, and the release saves that move
together with the previewed place. Leaf identities retain their terminal/view
entities. A changed tab or tree, in the shown tab or the one the pane came
from, cancels an in-progress drag; persistence keeps the existing schema and
conflict rules.

Tabs and workspaces are reordered by dragging their rows and switcher slots in
`app::desktop::sidebar`; `core` moves a workspace by id. A line on the row or
slot under the pointer shows where a release lands, and Escape ends the drag
with nothing changed. A drop saves through the same save worker. A drop made
while another save runs is kept by id and applied to the layout that save
leaves. After a failed save it waits: Retry applies it and Discard drops it. A
conflict drops it, so the notice that the edit was not saved stays shown.

## Output, drawing and input

A background reader decodes tmux control messages (scanning `%output` chunks
directly for escapes in `control::unescape_from`) into pane output, command
replies and layout events, coalescing consecutive output for the same pane
within the drain budget only while the urgent input queue is empty. A
terminal worker owns the engine
handles, drains consecutive pane output events in bounded batches before
copying screens, and feeds output into each pane's terminal state. For
streaming output, `Terminal` tracks a lightweight VT ground state so
`stream::write_until_wrap` (`scan_ground_safe`) fast-paths chunks when in VT
ground state with valid cursor geometry, autowrap on, insert mode off,
left/right margins off, and linefeed mode off — accepting printable ASCII runs
(including right-margin wraps), CR, LF when no wrap is pending, and simple SGR
escapes (`ESC[...m`), and falling back to exact wrap checking on other escapes
or controls, wrapping LF, non-ASCII bytes, or printable/SGR runs immediately
preceding a non-ASCII byte at the right margin. The worker publishes owned `Screen` data for the UI thread to draw, so drawing
does not borrow a live engine or wait for I/O. Published screens share
immutable `Arc<RowData>` row buffers: `Terminal::read_screen` uses Ghostty's
dirty-row flags to rebuild only changed rows (recycling displaced buffers and
always refreshing cursor, mode, and history metadata, while history reads via
`read_rows` bypass and invalidate the viewport row cache). The reader waits on
the queue limit only when full, and the worker wakes it only while it is
blocked.
If copying a screen fails, the worker reports a connection failure and stops
publishing updates. Partially copied frames never replace the last complete
display.

Embedded attachments split window-list maintenance from reconnection. Local
shown panes run a two-second window-list task that queries `session_windows`
only when tmux reports a change and skips the second UI
visit when no listing runs. Once the client has gone and reports nothing, as in
an ended pane, the task lists the windows every two seconds while the pane is shown. Healthy hidden panes run no recurring two-second
timer at all, and hidden embedded `TerminalView`s skip GPUI repaints while
their backend stays open. Reconnection runs in a separate task armed only when
an attachment fails or disconnects in a retryable state (at most one UI visit
per tick): at once, then half as often after each failure, up to every 30
seconds while shown and every two minutes while hidden. Showing the pane, or a
change in its agent or restart state, resets the backoff. A remote pane whose
stream was lost makes its first attempt without waiting for a tick, as soon as
its view has said what became of the input still on its way (`Settled`): the
next view takes that over, and nothing said later would be seen. An ordinary shell,
which has no such task, is opened again once by itself at the same moment. Retries never create
a session, and ended run views, ended sign-ins or remote opens refused for good do
not arm the reconnect task. A local run view or sign-in has ended only when tmux says that
its session is gone: its server lists its sessions without it, or nothing
listens at its socket. It is asked as soon as the client is lost, and any other
loss, such as a detached client or a query that timed out, is retried. On reader
EOF (`Shared::close`) or worker termination, the
backend emits an unconditional wake after releasing its lock so hidden views
drain any waiting pre-hide update slot, receive their final frame, and emit
`Disconnected` once without waiting for a draw or timer. Showing a hidden local pane sets aside any stale pre-hide update slot and
requests a fresh worker copy without blocking the UI thread: ready panes
refresh immediately on reveal, while a pane awaiting a deferred idle-resize
capture updates once its capture finishes. The set-aside update is dropped once
a fresh one is made; if the client exits first, it is handed over as the
newest frame there is. A stopped
Agent Interface Core agent's pane can ask Agent Interface Core to start or resume it (one authenticated
local request, never retried), after which the same reconnect path attaches. An
agent's pane, local or on another machine of the bound profile, follows the
agent's own restart from the roster list, and reads
the agent's inspection once when a restart it saw leaves the list, to learn
how it ended. An ordinary
shell that cannot be reached is started once through the same guarded creation
path as Open terminal, which refuses when the owning server cannot be verified.

On macOS the desktop process raises the standard 256 open-file soft limit to
at most 1,024, within its inherited hard limit. Each retained local terminal
client needs two pipes even while hidden. Other starting limits are preserved.

A window always acts as the person, even when opened from an agent's shell.
Desktop detects an agent session by the `AGENT`, `SOCKET`, `STATE_DIR`,
`REGISTRATION_ID` or `LAUNCH_ID` marker under the `AGENT_INTERFACE_CORE_`
prefix. It then runs the same program and arguments again, dropping all
variables under `AGENT_INTERFACE_CORE_` except `AGENT_INTERFACE_CORE_DIR`. It also removes `TMUX`,
`TMUX_PANE`, `GH_TOKEN`, `GH_ENTERPRISE_TOKEN`, `GITHUB_TOKEN`,
`GITHUB_ENTERPRISE_TOKEN`, `GH_CONFIG_DIR`, `GIT_ASKPASS`, `GIT_CONFIG*`,
`SSH_AUTH_SOCK`, `SSH_ASKPASS`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME` and `AGENT_BROWSER_*`.
Otherwise the `agent-interface` program, Git, `agent-browser` and the login-shell
probe would see that agent's restricted identity and accounts, new shells
would reach the agent's SSH keys, and attaching would use the agent's tmux
server.
`AGENT_INTERFACE_CORE_DIR` and `TMUX_TMPDIR` stay, so a private test instance still uses
its own Agent Interface Core and tmux server. A launch from the person's own shell, even
one setting `AGENT_INTERFACE_CORE_DATA_DIR` or `AGENT_INTERFACE_CORE_PROFILE_ID`, and the
command-line modes, keep their environment.

Before attaching, the app reads the selected session’s layout and then its
window list in separate tmux queries, so output from a user's hooks cannot mix
into the window records. It checks the server and session identity on both
replies and verifies the new control client after attachment, as
[above](#the-apps-own-tmux). Bounded tmux
command captures drain stdout and stderr via event-driven OS polling (`poll` on
Unix) instead of a sleep loop.

On connection or recovery, the worker captures the pane's current state and
only the history its local scrollback retains, then continues with subsequent
output. Capture and restore segments share immutable hyperlink strings, avoiding
per-segment copies of long targets. Initial snapshots are released after restoration. The reader queues
output only for panes in its selected window. A hidden local tile keeps its
control client and drains output. After an idle resize it defers a new
snapshot until the tile is shown, produces more output, receives input or a
history read, or its client exits. Showing the tile or new output waits one
quiet interval first: the first paint can resize the tile again, so one
snapshot serves both, and a session that is ending exits in that interval and
gets its held output drawn. Input for a stale pane, and a hidden tile's history reads, wait until its
snapshot arrives or its final frame is drawn, and that pane is captured before
other stale panes. A shown tile's reads answer from the rows it displays. Output arriving
during the wait is held, up to 1 MB. A client that has exited answers no
snapshot, so the held output is then drawn at the new size as the best final
frame available. A pane that holds nothing, such as one whose engine copy is
only a capture, keeps its last contents. Once another pane has been drawn at
the new size, from its snapshot or from output it held, that pane is drawn at
the new size beside it, so the other pane's frame is shown; otherwise the
previous frame stays.
In-flight recovery and disconnect handling still run while hidden. Recovery uses the state tmux
can report; it cannot reconstruct every historical parser or input mode.
tmux does not report a partly received UTF-8 character as pending, so when the
first output after a snapshot starts inside a character, the pane is rebuilt
again instead of drawing the rest as replacement characters.

tmux writes a capture's text into the control connection unchanged, so a
captured line could match the line that ends tmux's reply and make the reader
take the rest of the capture for messages from tmux. The app requires tmux 3.4
or newer and writes each capture into a named buffer
instead of its reply, with a name unique to that line and process. The line
then lists its own buffers, which saves starting a tmux client for that. After
the line's replies, a separate tmux client on the same socket reads each listed
buffer by its size using `show-buffer` and deletes it; one client cannot read
several, because tmux closes its output after the first. This unattached client
receives exact bytes without invoking the user's `after-save-buffer` hook.
A rebuild that does not finish tries to
delete the buffers its line named, on a separate thread; this is best effort,
and a process exit or a failing tmux can leave them. A pane whose session ends
can take the server with it between a capture and that read; when the read
fails, the rebuild waits up to 2 seconds for the control client to exit, and
if it does, the output already received is drawn as for any client that
exits during a rebuild. No other buffer is read or deleted. Version checks cover both the executable and the connected server
before capture or input is enabled. tmux 3.4 is the minimum because it excludes
named buffers from an ordinary paste; older servers are rejected rather than
falling back to captures in the reply stream.

The UI handles application shortcuts first. Other keys and paste operations
are prioritized ahead of queued output for other panes (while respecting any
already-queued output for the same pane or any layout or geometry change),
encoded on the
worker using each `Terminal`'s reused Ghostty key encoder and event for the
destination pane's reported input modes, and sent as literal
bytes to that exact pane. Navigation does not redirect queued input to another
pane. Input waits until a newly selected destination is ready. A wheel turn, a
press or a move on a grid drawn before the pane's last resize is dropped, as the
cell it names is another's by then; the release of a press that was sent goes to
the nearest cell. If an older tmux
server cannot report bracketed-paste state, multiline paste is refused until the
shell enables that mode in observed output; single-line paste remains available.
Pastes and dropped notes run a lightweight mode/safety check and scroll-to-bottom
on the terminal worker without charging payload bytes against the reader queue,
then stream off the worker thread in bounded chunks (~16 KiB encoder scratch
buffers, unmeasured scheduling choice; 1024-byte `send-keys` chunks on local
tmux, up to 32 KiB wire payloads on remote terminals), preserving UTF-8 and
CRLF pairs with one bracket pair and aborting on close or write failure. On
remote terminals, a single dedicated writer thread owns the socket writer over
a single-slot channel, flushing coalesced latest pause/resize state before and
after each acknowledged input chunk and notifying the grid worker only of a
write failure, so the grid worker performs zero blocking socket writes and keeps
draining echoed output without deadlock. The grid worker reads whether its pane
is shown, and since when, from the shared state, and counts the repaint timeout
from the show or the repaint's last output; showing or hiding the pane wakes it.
A remote terminal's modes are known only once a repaint ends, so the grid
worker holds the key or paste the view is sending until then; the rest waits in
the view's queue. If the stream ends first, or the input has itself waited for
as long as that timeout, that input and any after it in the same repaint are
refused as not sent. So is what waits behind it in the view's queue by then, even
if the repaint has ended since. A scroll or a click that reaches the worker during a
repaint is dropped. One made after a held key or paste waits behind it in the
view's queue and follows it: it is applied once the repaint ends, or dropped if
that input is refused. A watched terminal refuses typed input at once. Input
whose write fails part way is said to have perhaps arrived in part. No input is
carried over to a later connection, but the pane goes on saying either of these
after it reconnects, until it is clicked. If what was typed last did not arrive
whole, the pane's next view of the session sends nothing typed before its own
screen is there, or the program would get the rest of a line alone. That holds
for a note or paste that the queue or the session refuses as for a key. A click
or a scroll in between, dismissing what is said or not, does not change that.
Each view admits at most 64 outstanding input operations (plus a reserved slot
and 64 bytes for a mouse release) and 8 MiB of normal payload; one separately
tracked oversized paste or dropped note (>4 MiB) consumes 1 of those 64 slots
without charging the 8 MiB normal byte budget so preceding and following keys
still fit in FIFO order (all queue/threshold sizes are unmeasured scheduling
bounds). Input retained by an encoding request after its caller times out stays
charged until released. Scrolls take at most half of the slots, so a trackpad
leaves room for what is typed. Excess input is rejected visibly without
blocking the UI, but a scroll that is not taken is dropped without a word: it
leaves what the pane says of typed input. Why a note or paste was refused is said
until the person clicks, types or gives another; a scroll, a pointer movement or
the end of an earlier upload leaves it.

The focused terminal exposes its active pane and input caret through GPUI's
native accessibility bridge. Text ranges preserve terminal grapheme clusters
and cell positions. The caret follows an in-viewport program cursor even when
the program hides its drawing. An off-viewport cursor or capture-only recovery
placeholder is not exposed. When that position is unavailable, the node exposes
output as a plain value without text-run children, disabling native text-range
attributes rather than letting the macOS adapter invent a selection at zero.
Embedded terminals bypass GPUI's drawing cache while accessibility is active,
because that cache does not replay accessibility nodes or focus. On macOS accessibility
is active from window creation, so embedded terminals always bypass this cache.
The terminal role distinguishes inspectable program output from an editable
document: dictation tools can locate the input and send a normal
paste, while replacing the output buffer through a value setter is unsupported.

Closing a pane allows queued input, including a final mouse release, up to one
second to drain, then cancels the connection. Another window of the session, or
the same one again, is connected only once every input the view shown had taken
is answered, so a long paste is sent whole or said to have arrived in part.
Until then the pane says that it connects and takes no new input, and the
window chosen last is the one connected. A control client that cannot detach
within another second is terminated; its tmux session is not terminated. An
input write that times out terminates its connection before returning, so
queued input cannot arrive later. Disconnect diagnostics retain tmux exit
reasons and transport failures.

The app uses background workers for storage and terminal work. The library
crates expose synchronous operations; `app` owns scheduling, cancellation and
shutdown. Workers pass owned data rather than engine or database handles to the
UI thread.

`app::diagnostics` owns the desktop process's `tracing` subscriber. Product
libraries emit structured events without choosing a destination or initializing
global logging. The saved `logging` preference selects Off, Warnings (the default),
Debug or Trace and reloads the filter immediately. Off disables new events; queued
records may drain, and existing files are not erased. The writer defers filesystem
initialization on an Off launch until logging is enabled and a record arrives. Neither development builds
nor `RUST_LOG` enables verbose output. Only the explicitly instrumented app,
tmux and roster targets are admitted; dependency HTTP logging is not enabled. Events cover lifecycle boundaries and operation
timings; terminal byte parsing, painting and input carry no per-character logs.

The JSON formatter feeds a lossy 1,024-record background queue. Queue saturation
does not block the UI or terminal workers; the drop count and write failures are
visible in Settings. The writer rotates four 4 MiB files, rejects records larger
than 16 KiB and uses a private owned directory and regular files. A separate
advisory lock serializes rotation across desktop processes; lock contention is
reported as a failed write, rather than blocking producers. The worker guard
drains queued records during normal shutdown. Forced termination may lose queued
records. Instrumentation records pane/process/session IDs, classifications and
timings rather than terminal bytes, input or HTTP payloads. Error context and
identifiers may still be sensitive; this is not a universal secret-scrubbing
boundary. Users explicitly select detailed logging and manage its local retention.
Off does not disable functional storage (layouts, settings and resumable setup
state), tmux history, or user-visible operation errors. Failure logging leaves
existing lifecycle decisions and errors unchanged.

## Saving and shared libraries

An absent library is initialized with one empty workspace. SQLite builds the
initial database in memory; its serialized bytes are written through the securely
created staging file handle, so SQLite never reopens a replaceable staging path.
Reads validate ordinary stored columns and the record in one database snapshot,
using dedicated PRAGMA statements that cannot resolve database-defined views.
SQLite values are bounded to the 16 MiB record budget plus 1 KiB for row metadata.
Writes require the canonical table declaration without added constraints, triggers
or indexes; object association checks follow SQLite's case-insensitive identifiers.
Existing databases are opened without automatic repair or replacement. Invalid or unreadable files
remain intact and produce an error in the UI.

A storage worker polls for changes made by other windows or compatible library
writers. Edits are reconciled against the document they started from using the
shared merge rules. Structural changes are saved before replacing the visible
arrangement. Conflicting edits refresh the shared arrangement and ask the user
to repeat the edit; failed saves offer Retry or Discard.

Workspace and tab selection, pane expansion, and attachment-window selection
are local to each native window. Header double-click and the pane shortcut toggle
expansion for the selected tab without changing the saved split tree; Escape
restores that tab. The pane's card notes the second press of a double click on its
way down and expands on its way back up, unless a control in the header ended it
(`ui::keep_double_click`). Each tab retains its own expansion during navigation and shared
library refreshes. The schema-v2 root `focus` flag still seeds only the initially
selected tab; other tabs start unexpanded in a new window. Ordinary-shell identities belong to the saved
library. Closing a native window detaches its clients without issuing
session-termination commands; navigation keeps them attached.

## First-run setup

After Terms acceptance and until setup is complete, an ordinary launch shows a
layer over the workspace window (`desktop/onboarding.rs`, hosted by
`Browser::start_onboarding`). The remaining steps share that window.
Existing libraries and preferences are preserved
and do not count as completed setup. An explicit `--data-dir` launch opens that
library directly.

First run is the person's first profile. A profile is where agents, sign-ins,
skills and policies live, so first run makes one with New profile's own screens,
or joins one another machine is home to, and asks for nothing it can check or
default instead. On a ready computer a new one takes three presses: the
question, Continue on the name, then Start on the orchestrator.

On a fresh launch the Terms window plays the opening scene before showing
Accept. A skip advances the scene and leaves acceptance pending. Replay is
available until acceptance, which saves `intro_seen` with the Terms version.
An installation with accepted Terms and an unseen scene can still play it
in the workspace layer. Over about five seconds, the app's face
laughs, looks around and winks into the icon, with the same keyframes as the
website, then shrinks and rises to the top of the first-run column, where it
stays while each screen's words change under it. Any key, a click or Skip jumps
to its handoff, and a system that asks for reduced motion opens without it. So
does a window drawn in software (gpui's `is_software_emulated`, or a renderer
named as llvmpipe, lavapipe, Windows' Basic Render Driver or the like, which
OpenGL may not report as software), and any window on WSL, or drawn through
Direct3D 12 there, whose frames reach the screen through a remote display:
every frame then costs the processor that typing and clicks wait on, so the
app sets `App::set_reduce_motion`: first run has no
scene or screen fades, and spinners drawn with gpui's animations hold still.
The face's strokes are drawn as rows of round dots rather than paths, since
each batch of paths costs a full-window pass every frame, multisampled where
the adapter supports it. The scene is a
pure function of time, redrawn every frame, ending on the app icon. Its clock starts on the second painted
frame, so a slow first frame cannot eat the laugh.

A working agent's arc (`desktop::turning`) turns without its window being
rendered. GPUI renders from the window's root whichever view is notified, and
replaying a cached root would leave out its accessibility nodes. So the arc is
painted once with a tagged transformation, and the platform window wrapper
(`desktop::zoom`) presents the last frame again at each of the turn's 24
positions, from a copy of the scene with the tagged sprites turned. It asks at
most 30 times a second, so it does not lift GPUI's limit for an inactive window
with other work waiting. The arc keeps its clipping and its layer, and a hidden
window gets no frames. A script's cursor and a running review's pulse still
redraw the view that shows them.

Once Terms are accepted, first run checks this computer. tmux uses the terminal pane's
[`tmux_binary` resolver](#the-apps-own-tmux) and version check: one older than 3.4 counts as missing, and the
screen says which version it found. A package with a tmux of its own puts that in
place first (`place` in `desktop/own_tmux.rs`). The folder's lock makes this wait
for the `bring` of the app's start, so on a Mac without tmux nothing is said about
it. What counts is whether there is a tmux to use afterwards, not what `bring`
said, since it does not run a file again that is there already. If there is none,
the screen gives the reason before anybody clicks, and its button is Try again.
Git and the Agent Interface Core CLI are looked up after the user's
interactive login shell runs its startup files, because an app opened from the
Dock has a short PATH. The probe itself runs in `/bin/sh` so non-POSIX login
shells can supply PATH too. Standard installation directories, including
OpenCode's `~/.opencode/bin`, are appended without overriding the shell's PATH
order, also those that aren't there yet: the PATH is kept, and a program that
comes later is found by it. Agent Interface Core refuses every start in a sandbox
over a folder in PATH that it can't follow, so a missing one is left out where a
file, a link to nowhere or a folder that can't be listed or entered is in its way
(`can_come`), and Homebrew's `/opt/homebrew/bin` on any computer but a Mac.
The shell has an eight-second deadline; its output goes to a temporary
file instead of a pipe, with positional reads limited to 256 KiB. Agent Interface Core
counts as answering when the first profile it serves (after setup, the one
setup named) lists, shows, connects and returns its roster; these reads change
nothing. While waiting for the check, the app shows the icon and
“Getting things ready…” above the workspace.

Which of the two it is, is asked once nothing is missing
(`desktop/onboarding/new_or_join.rs`), and nothing is sent while it is asked. The
question shows where Core lists no profile at all, or no list can be read: on a
fresh computer Core's service doesn't run, and a stopped one with a profile
looks the same. So where the list can't be read, Set up a new profile first has
Core start its service, with the `start_service` below (`Onboarding::start_stopped`):
if Core then lists a profile, first run goes on with that one as if it had been
listed at once, and else with the name. A join is answered by Core. Once the question
shows, no later check changes the way; only the person does. Back from the name
screen drops the flow, while nothing was sent (`Flow::unsent`). Starting Core
can reveal a profile that disappears before Try again. The question was still
asked, so Back and Escape still work on the name screen. Where Settings
removes the profile setup goes on with, the question is asked anew, as on a
computer without one.

A list with a profile of this computer in it, also a failed or locked one, asks
nothing: no question, no name and no `initialize`, since Core would keep that
profile and drop the name. First run goes on with it as an interrupted one does with
its saved profile, below (`Onboarding::own_to_open`). Of several it takes the one
Core would keep: the one served with the lowest ID, and where none is served the
lowest ID (`Probe::own`); one this computer only joined counts only where it has no
other. The choice is saved as `setup_profile` only once the workspace is bound, so
Try again chooses anew from the new list. Setup asked for in New workspace, the
profile popover or Settings goes back there instead.

These screens are built inside `components::Stops`, which makes every ready
button of the shared makers a tab stop of GPUI's, also those of the Pro card.
Settings is drawn in it whole (`Stops::around`, an element): its pages are views
of their own, which GPUI builds while it lays the element out, and no page is
handed anything. A button is a stop if a shared maker made it or if it goes through
`stop_quiet`, and a field if it tracks `field_focus`; `stop_field` on its frame only
brings it into view. Elsewhere in the app the same makers give no stop. A button's
stop is known by its element ID alone, so a button's ID stands once on a page. Settings hears Tab before its pages do (`SettingsWindow::tab`).
GPUI walks the stops of the whole window, so Tab passes over what lies under
first run, and it scrolls nothing, so the stop reached scrolls itself into view.
It presses a focused button as the key is let go, if it went down there, and a
repeat counts for that too. So a screen drops a held Enter or Esc, and a held Space
where a button has the keys (`Stops::drops`). On X11 GPUI tells each repeat as a
press of its own, so `desktop::held` tracks Enter, Esc, Space and Tab across
the app. It uses the releases GPUI reports and asks the X server whether a
key is down on release and when a window of ours gets the keys. A key that a
web page hands on is not noted, as its release stays with the page
(`held::from_page`): for Escape the page's own view tells presses and repeats
apart (`held::PageEscapes`), each other key is a press. The
guards of first run, the Terms and the profile's screens ask it, and so do Settings,
the views and the quick view, where Escape held on closes one thing alone, and every
`NameField` before Enter sends what is in it or Escape leaves it. An agent takes Escape as the order to
stop, so a terminal gets the repeats of one only where it got the press
(`Browser::escape_in_terminal`). A release that X lost costs it the next press, as it
does every guard here. The finder and the profile picker
check for a held Enter before their fields hear it. Both the window and the
finder pass the full key event to `NewPane::key`. When a focused button or field goes,
the window gives the keys to the closest element around it that is still drawn
(`Browser::keep_lost_focus`): the Join page, or first run itself, which
therefore holds its focus also while it gets things ready. The Terms window is
built inside `Stops` too, and takes lost keys back itself. What a press brings
comes into view by `components::Reveal`, as a stop does: a layer over the button and
all under it scrolls the stage when it is drawn next. While the button works, the
layer follows what is added, as the reason for a refusal comes with a second look at
the computer. It stops once the stage isn't where it put it; where the content got
shorter and GPUI scrolled back for that, the stage still is.

Join shows the Join page's own component (`profile_join::Pane`, below) and never
sends `initialize`. Once Core has joined, first run saves the profile's ID as
`setup_profile`, as it does for one it made, and opens it without a press and
without a guide, since it has its agents (`desktop/onboarding/joined.rs`): the
service is started if the list can't be read, the profile is waited for up to 30
seconds, and a workspace is bound to it. First run ends, and forgets the saved
ID, only once the saved library has that workspace, so closing the app before
then carries on with the join. If the profile doesn't answer, its home is away,
Core doesn't serve it here yet or the workspace can't be saved, the screen says
so with Try again and Continue with terminals; the name screen never follows a
join. A profile this computer only joined is told by `home: false` in Core's
list, whatever its state: found without a saved ID, where the app closed before
it heard of the join, or read for a saved one, it takes this same way. Where Core
says nothing of its home, it is carried on with as this computer's own.

Nothing is set up before the person names a new profile. Its Continue
runs Agent Interface Core's own setup, `agent-interface setup --file REQUEST --jsonl` with
a schema-4 `initialize` request (`profile_name` as typed, `service: user` and
the `core-v1` starter), which decides what the computer is: it makes the first
profile with that name and the login service (`initialized`), starting this
installation's own login service, or keeps a profile the computer has
(`existing_preserved`), which by now is only one that came since the list was read. First run goes on with the profile setup names in
`data.profile.profile_id`, and never asks the service for another profile, as
a second one needs Pro. The service is not named on screen unless the person
opens Details, or no `agent-interface` command is installed. The
app restarts no service itself: it can't tell safely whose a login service is,
and setup starts this installation's. The request lives in memory for the run:
after lost output, an answer its exit code contradicts, or `outcome_unknown` or
`setup_failed` with `same_request`, the same request is sent again under the
same ID, up to three sends. Any other answer is shown in setup's own words,
such as how to start the service (`service_unavailable`, which names
`agent-interface up --detach`) or PostgreSQL; when setup says the same request may
follow, Try again sends it again, else a new one; setup that never ran, such
as a `agent-interface` that can't start, changed nothing, so Try again makes a new
request. First run saves the profile setup named, with any Git name and
email typed for it, before giving it 30 seconds to answer; Try again then
waits for that profile again rather than sending setup another request. An
older service that answers says to upgrade. A failure stays on the name screen, in
setup's words, with Try again and Continue with terminals.

While Core is being updated or restarted, setup can answer
`action_required` with `upgrade_in_progress` and `same_request`.
First run shows Core's message directly for `initialize` and on the main
line for `start_service`. Try again resends the
request. For `join_profile` the page shows a quiet note and keeps asking
on its own with the original code and folder.

Before sending `initialize`, `start_service`, or a fresh `join_profile`, a
worker runs `agent-interface --version` (`desktop/core_service.rs::too_old`).
If Core reports a version older than `MINIMUM_CORE`, the app stops before
sending setup and tells the person to run `upgrade` with that very program, by
its whole path, as a terminal may find another `agent-interface` or none
(`desktop/profile_picker.rs::core_too_old`) — directly on the main line for
`start_service` (`Service::Unserved`) and on the join page, leaving any kept
request ID intact. On an unreadable, non-zero, or timed-out `--version` answer,
setup is sent all the same. Terminals go on in both cases.

An interrupted first run resumes the saved profile by ID, with any Git name and
email typed for it (`desktop/onboarding/resume.rs`). If the local profile list
is unavailable, first run sends setup's `start_service`, which starts this
installation's login service, makes no profile, and says only that the service
answers (the roster crate's `profiles::setup::service`). Any other answer is
shown in setup's own words. Try again sends `start_service` under the same ID
while setup says `same_request` may follow, or when its answer was lost, and
else begins with a new `start_service`. First run uses only the local list to
find the saved ID. Once that list shows the ID is gone, first run reads the
computer anew and begins as above: with the question if it has no profile, else
with the one there is. If the saved profile still doesn't answer,
"Agents can't start yet" offers Try again and Continue with terminals.
Details shows the reason and the service log location. Its line says that the
service couldn't be started, unless Core reports the update above, lists the
profile as failed or inactive, or is one this app can't work with. For a
service that answers without serving the profile (`Service::Unserved`), the line
is Core's reason, that the profile is locked without Pro, or, where Core gives none, that
it isn't serving this profile. An older Core is told apart with what to do, and
one of another protocol version is named as such, never taken for no profile or no answer. Without a `agent-interface` command nothing has failed: "Agent
Interface Core isn't installed" offers Continue with terminals and Check again. tmux and Git, when missing, are one screen with one Install
button. They install through the system's own installer: Apple's command line
tools or Homebrew on macOS, and on Linux the package manager behind `pkexec`'s
graphical password prompt; without a package manager or that prompt, the
screen says so. Where the app has its own tmux and that can't be used, a screen before
this one says why, whether Git is missing or not. Its Try again is the check itself,
which puts the app's tmux in place and takes any other that works; it installs
nothing. The check also looks for Homebrew then, whose command the screen only
offers to copy. Installs run off the UI thread with a fifteen-minute deadline,
write their output to a temporary file, and explain a failure with its last
line. Apple's installer opens behind the app, so first run brings it forward:
it looks for that program every 200 ms for five seconds, asks macOS to activate
it as an agent's Chrome is, and stops once it is the active app. Another click
brings one that is still open forward instead of starting it again.
First run checks again when an install ends and every few seconds while a
system installer it opened is running. GitHub CLI is not checked: nothing in
the app depends on it.

The first profile's screens are New profile's `Flow` in first-run mode
(`profile_management/flow.rs`). A saved or discovered profile opens on
`Screen::Opening` through lookup and connection. Try again reads that same
profile, and Continue with terminals is available throughout. If the list
confirms its removal, first run drops the flow and asks New or Join again.

A new profile starts at "Name your first profile", with Personal
selected so typing replaces it. First run puts the profile and Git fields
in the screen's `Stops`. A click beside the card returns focus to the
card. Enter there or in a field submits the name. A focused button
takes Enter itself. The separate New profile screen keeps its
field cycle (`Flow::tab`). Under the name, a line shows the Git name and email the profile's
agents will commit as: this computer's own (`git config --global`), never
another profile's. Change is available when adding a separate profile.
On a computer without both, the
line reads "Git name and email, optional", and Add opens two fields. Once the
profile runs, the app sets the computer's pair, or a typed one, inside a
profile with its own accounts; a profile on the machine user's accounts
commits with this computer's settings, so a typed pair fills only the ones
the computer lacks. The computer's settings are read with the files they
include, and one that can't be read is never written; the write finishes
before the profile is bound. A profile setup kept keeps its own Git settings
unless a pair was typed. Continue runs setup (above) and the authenticated selection on
the profile setup named, as New profile does with the one it creates; no
second profile is asked for, as that needs Pro. New profile shows the
computer's pair with Change, and opens the fields when the computer has no
pair. Profile requests
keep their journal in the library folder, so creation makes that folder (0700,
as the library does) when first run reaches it before the window's library
has. The workspace window then binds the library's untouched starting
workspace to the profile (a new workspace when the library already holds
more), as soon as its library has loaded. Name or Opening stays busy
while the matching `first_bind` waits for a read or save in progress, then
while `pending_profile` holds the binding. The window reconciles the save
before first run draws the guide. A profile that already has a workspace
needs no save. Only the binding’s own failed save offers Try again, which
reuses the same layout and connection. Skip for now leaves the failed save
with the window, where Retry saving and Discard are visible.

The orchestrator's screen (`profile_management/choices.rs` in guide mode) has its
name, the tool it runs in and Start. In first run the guide renders in a child
view after the stage, so both draw with the same `Stops`. A tab stop and the
answer to Start scroll the same column. The guide leaves Enter on a focused
button to GPUI, and composing keys and line breaks to the field. A click
that focuses the stage gives the keys back to the guide. While sign-in
replaces the guide, the stage leaves the keys to that dialog. Tool cards
keep their focus handles across installation so Enter stays on the same
tool even when the installer fails.
Each tool card says whether that tool is
signed in in the profile, needs a sign-in, can't be used yet, or needs installing.
Signed in is read from one place, here and on Add agent's cards for this
machine or another: the chosen machine's `GET /api/runtime-accounts`, as the
state of the default account an unpinned launch uses. The tool catalogue's
`authentication` says nothing about a login and only stands in until that
read arrives.
Start waits for that read, which the guide makes anew whenever it reads its
tools (`Form::needs`). An empty `capabilities.managed_modes` means that no
agent can start in the tool: Core's `reason` stands under the cards, and
another tool is chosen while the person hasn't picked one. A tool the
catalogue has while Core says that it isn't installed, or hasn't looked yet, is
`Needs::Look`: a machine reports its tools to Core about once a minute, so one
just installed is reported late. After an install that ended well the form asks
Core once to look now (`Form::ask_core_to_look`) and waits for no answer. The
guide reads the accounts again every 5 seconds (`Form::look_again`), and the card
and the main button say that it is being checked. After two minutes Core's
reason stands there like any other. Where that is `not_installed`, though the app
finds the tool, it is `Needs::Missed`: Core looks only in the PATH its service was
started with. `SandboxHelp::missed` then shows the two commands that give the
service a terminal's PATH, for one that starts at login and one that doesn't, and
the app runs neither. What was copied there is kept apart from the sandbox's
command, which the main button follows. A tool just installed is `Needs::Look` too
while the accounts can't be read (`Form::unread`), for the same two minutes.
Where the reason is `unsupported_version`, or `native_executable_required` for a
tool that is a script, which never runs in the sandbox whatever `managed_modes`
lists, and the app knows the tool's official installer, it is `Needs::Update`:
the main button and Enter run that installer, as Install does, and never by
themselves. Core may go on naming the old version after it, so a tool just updated
(`Form::updated`) is `Needs::Look` until neither reason is given, or for those two
minutes. One that nobody updated is said to be too old at once, and Check tools
again doesn't begin the wait anew. An installer that ends chooses its tool
(`Form::wanted`), unless the person chose another one, signed in or pressed Start
meanwhile.
When the tool has no account and `capabilities.sign_in` says the app can add
one, the main button and Enter sign in first. `views/accounts/first.rs` puts Usage's own
sign-in dialog in place of the guide's choices and gives them back when it
ends. In first run the dialog draws its buttons, links and code field with
the guide's `Stops`, so the same column scrolls to a focused control and
the screen catches repeated keys before they reach the dialog. It routes
Escape and plan arrows even when focus leaves the card. Enter stays with
the focused control. Buttons pass selection shortcuts to the dialog,
while the code field handles its own. Behind another workspace the dialog
opens no page and leaves the clipboard and keyboard alone (`Flow::shown`).
In every other case Start stays, because an agent without an account
signs in in its terminal after a read that failed,
unless a tool just installed still waits for it, or in a tool the app can't
sign in to. A start that setup refuses with
`account_required` reads the accounts again like every stopped start. While the
button then offers the sign-in, setup's sentence stands under it. It goes once
the tool is signed in to and isn't shown under another tool, but no other edit
takes it away (`Form::shown_failure`). The person starts the agent.
Only the tools setup starts an orchestrator in are shown: Claude Code, Codex
and Antigravity CLI. Install, for Claude Code and Codex, uses the tool's
official installer and the login shell's PATH, without the folders that aren't
there (`installer_path`): an installer names its own folder in the shell's
startup files only where the PATH lacks it. OpenCode, which setup can't start, is not offered. While Claude Code or Codex shows as not installed, Check tools again
reads the login shell's PATH again and reloads the tools, so one installed
outside the app is found. The first choice is a signed-in tool, else an installed one.
Folder, instructions, model, greeting and orchestrator sit under More options; the
orchestrator switch starts on for a profile's first agent. The
orchestrator starts as `orchestrator`, working in `~/Agents/orchestrator`, which setup creates
(`create_directory`); a folder the person chooses must already exist. Its brief
is the coordinating `orchestrator-v1` template or the person's own
instructions. The orchestrator starts through setup's schema-4 `first_agent`
request, saved in the profile's setup journal before it runs and retried or
cancelled as that saved request. While it starts, setup's steps show as one
status line under the button, and as soon as setup says its CLI runs
(`agent_ready`), its pane opens: a sign-in, trust or terms screen may still
wait in that terminal. The layer fades over `reveal_ms` while the panel
eases in. The transition uses the last measured card bounds and the focused
pane's bounds. Skip for now on either step continues to the workspace without starting an agent:
an empty one gets a tab with the New pane page. Continue with terminals, and Use a terminal
instead where the orchestrator couldn't open, give it a tab with a running terminal and the keys:
tab and terminal are one save (`Browser::open_first_terminal`), and first run fades meanwhile.
Neither touches a workspace that has tabs, or one of an upgrade. A start
that fails keeps the choices. While its saved request is open, Try again sends
that request again when setup allows it, whatever was changed since; a new one
follows only once it is closed, cancelled or forgotten under Earlier setups.
In first run, the recovery panel shares the guide's keyboard stops. Its rows
and actions use `Reveal::within_nested` to scroll both the list and the stage.
The toolbar scrolls with the stage alone. When a row or action disappears,
the panel takes focus so the next Tab starts on the new page.

What the computer lacks for the sandbox is Core's to say: `agent-interface
sandbox check --json`, read by `profiles/sandbox.rs` in the roster crate and run
off the main thread by the app's module of that name. `desktop/sandbox_help.rs`
asks, holds the answers and draws the help, for any page that needs it; the
guide's `choices/sandbox.rs` ties the main button to it. It is asked
as the step loads, on Check again, after a start refused for want of a sandbox,
and after a restart; only the latest answer counts. The app shows the answer's
command and never runs it: the main button copies it, and only then asks again.
The answer looks at the machine, while the running
service looked only as it started, so the service is asked at the same time:
`cannot_confine` in `GET /health` on the profile's socket is its own reason
(`Connection::health`), left out where it can sandbox an agent. Until then it says
that no account can be signed in to, so the accounts are read again as soon as the
reason is gone (`Event::Served`), whoever restarted it. While it
gives one on a computer that is ready, the main button runs `agent-interface
service restart` instead of a start, after asking where `Client::agents_running`
finds agents on this computer in any profile, or can't tell. Where Core has no
such command, or a restart changed nothing, nothing starts either: the step shows
that reason, and the main button asks again. A profile that service doesn't
serve has no answer there: `profiles show` then gives its reason, which holds the
start before all of these, with a sandbox or without, as setup's refusal
wouldn't name it. The main button waits for these answers, 15 seconds at most
and 8 more for that reason, because a start can fail for want of a sandbox
without saying so. What can't be read claims nothing: without any answer the
start goes ahead.
The same answer of the service carries `tools_missing`, the tools a sandboxed agent
on this computer wouldn't find for GitHub. The app keeps each entry's `name`, `found`
version, `restart` and `message`, and leaves out one that can't be read, which costs
no other field; no list and an empty one look the same. It holds no start. Only
once one was refused for want of a sandbox, and nothing above is found, the step
shows the `message` of each entry without a `found` version, which may be the cause
and needn't. The main button then restarts the service if every one has `restart`,
else asks again once, and after that starts.
A new start forgets the refusal, and a changed choice hides what it brought up.
Setup's result can say more on such a refusal: `reason` `tool_unusable` beside the code
`sandbox_unavailable` means that the machine can make a sandbox, but a tool that agents
need there is missing or can't be used as installed. Any other value, or none, changes
nothing. `Event::tool_unusable` carries it, and `SandboxHelp` holds it until the next
start, over a restart too: the step then says so in a sentence of its own, without How
to fix it, and offers no start without a sandbox until a choice changes. The setup
journal never keeps it: an app from before the field can't read a record that has it,
and one such record holds back every new start. So `setup::Pane` puts it back onto the
result it reads there right after the run, and a request opened later shows none of it.
Add agent's form asks the same as it opens and shows the help under Start
(`Form::sandbox_place`) while this computer is chosen. There nothing missing holds
Start: whether an agent starts is Core's to say, which can let OpenCode run
without a sandbox. Only a restart of the service begun in the form does
(`Form::restarting`), also for another machine, as that start goes through this
service. Core refuses a start for want of a sandbox with the code of any other
conflict (409 `conflict`), so the cause is never read off its answer: after a
refusal on this computer (`Answer::Refused`) the page asks again and shows what is
missing under Core's reason (`setup/sandbox.rs`). The form is kept behind that page:
Try again brings it back, and its next start has a request ID of its own. It then
reads the profile's agents again, as Core keeps the agent of a start it refused.
Settings' page is what scrolls, so `SettingsWindow` hands its `ScrollHandle` down to
`Management`: the profile's page comes back where it was before a setup took its
place.
Each connection the form makes reads the profile's entry anew first
(`profile_management::connect_anew`), as Machines and Open shell do: a restart, from the form or
in a terminal, gives the service another `instance_id`.
Add agent starts the agent with `POST /api/agents/start` on the profile
socket, carrying `x-agent-interface-request-id` (a UUIDv7) so a repeat after a lost
reply gets the first result, and the tool list comes from
`agent-interface runtimes --json`. When `GET /api/profile/machines` lists another
machine, the form offers a Machine choice, this machine first and offline
machines shown but not choosable. On another machine the agent works in a
repository (`owner/name`, sent as `repo`) or a folder there (sent as `dir`),
checked as text only and never made on this machine; the start names the
machine by its full ID, and its tools come from
`GET /api/profile/machines/{id}/runtimes`. A name is taken there while its agent is
on another machine than the one chosen, or on one that isn't known (`Form::taken`),
since that start would move the agent. A start on this computer names no machine, so
Core moves nothing: it gives the new agent a number, or refuses while the machine
that has the name is off. The form says so (`Form::used_elsewhere`) and holds
nothing. A service without that route, or a
machine whose Agent Interface Core is too old to list its tools (a 503 `unavailable`
naming that machine), starts the profile's default tool. No pane opens here
for an agent on another machine: it appears in the panel with that machine's
tag.

The layer offers the same persistent interface-size setting as the workspace,
including during the opening scene. Changes in the Terms window apply at
once and are saved with acceptance. Progress is saved as `[setup]` in
`settings.toml`: an interrupted first run resumes without the scene, and a
profile made before the app closed (`profile`) goes straight to its orchestrator,
a joined one to its workspace.
**New Profile…** in the application menu shows the same two screens in the
content area, titled "New profile" and "Start your orchestrator", with Cancel and Skip
for now. An explicit library directory skips first run.

A workspace without tabs offers the guide alone, by a button in its finder
(`NewPaneEvent::StartOrchestrator`), while `LiveAgents::none_registered` holds:
the newest roster read succeeded, is still fresh and lists nobody, and this
computer is the profile's Home. On the finder's first screen the fixed button
comes last in the arrow cycle, without a number. Enter checks the live choices
again, so a button that disappeared cannot open the guide or another row.
The profile's page in Settings offers it too, by
the roster that page reads while it is open, and leaves Settings for it
(`StartOrchestrator`). `Browser::open_orchestrator` goes to the profile's
workspace, the one shown before any other, connects it again if that failed,
reads the profile and opens
`Flow::guide_for` over that workspace, for as long as it is on the profile. A
profile without a workspace has the guide over the one shown, and gets its own
with its agent. Skip for now then makes no tab. The agent's tab opens in that
workspace too (`Flow::own`), while it is there and on the profile, else in the
profile's first. New profile or a guide that shows in any workspace of the window
is gone to instead, never replaced.

Before any of this, and before the workspace window exists, `desktop::terms`
asks for acceptance of the Terms of Service and Privacy Policy in a window of
its own. Until Accept, no library opens, no session is restored, the agent
service is not started, and New Window, New Profile, Open Library and Settings
only bring that window forward. Accept saves `[terms]` (`version`,
`accepted_at` in RFC 3339) in `settings.toml` and, only once that save has
succeeded, opens the app as a launch normally would; a failed save is shown on
the screen and Accept tries again. Enter accepts too, while no other button has
the keys. Because the check compares the saved version with
`core::TERMS_VERSION` (re-exported as `terms::VERSION` and shared with `bench`), an install that predates the screen and a changed version
both ask once, explicit library directories included. The documents are hosted
on the website; the app only links to them, from Settings and, on macOS, the
Help menu (the pinned GPUI does not draw application menus on Linux).

On a default launch (no `--data-dir` and empty `AGENT_INTERFACE_DATA_DIR`),
`desktop::earlier_folders` checks beside the configuration folder for a
`.agent-interface-pending-folder-move` record left by an interrupted move from
an older release. That check precedes diagnostic logging because the XDG state
and data roots can coincide; when the marker is present (or cannot be checked),
the Terms window stops with an attention message and Quit so launch never opens
an empty library beside it. Where the marker is present the message names 0.5.9, the
last release that finishes such a move; the record has to stay for that. Where it
cannot be checked, the message asks to make it readable. `desktop::earlier_folders` also continues reading
any existing `earlier-folder-acceptance.json` receipt beside `settings.toml`
for saved Terms acceptance and an in-place library path (checked by default
library lookup after CLI and environment overrides).

### Limitations

- The Git name and email are not part of the create request. Once the profile
  is running, first run opens a shell in it (`ensure_shell`, which starts in
  the profile's home) and runs `git config --global` there. This is best
  effort: a failure is logged, the profile still works, and the person can set
  them later inside the profile.
- Repository access is not set up during first-run onboarding itself. A profile
  that keeps its own accounts has its own home, so the person's own SSH keys or
  terminal `gh` login are not visible to its agents; set up the profile's GitHub
  App and sign in from **Access › GitHub** (below), or run `gh auth login` in a
  profile shell if needed.
- First run's setup makes the person's first profile (named on its first
  screen, Personal unless they change it), keeps the one this computer
  already has or joins another machine's, and its login service only, and restarts no service. Under WSL it needs systemd enabled in
  `/etc/wsl.conf`; without it setup can't start the login service and first run
  offers Continue with terminals. WSL has not been verified with this flow.

## Appearance and integrations

Native appearance and shortcuts are saved separately in `settings.toml` under
`$XDG_CONFIG_HOME/agent-interface`, or `~/.config/agent-interface`. Shared colors,
spacing and components are described in [Design](DESIGN.md). The settings reader
accepts regular files up to 64 KiB, including symlinks to them; unreadable,
oversized or invalid settings keep the defaults without waiting on a pipe.
The 64 KiB threshold is unmeasured. Saves check the encoded TOML before
replacing the file so the reader can load it again. First run checks that a
typed Git identity fits before starting setup when it must save the identity in
global settings.
A save writes where a settings symlink leads, so the link stays, and creates
the target when it is missing; a target whose folder is missing, a target
that is not a file, or a chain of links the system refuses to follow fails
the save. A save changes only what this copy of the app changed since it last
read or saved the file, setting by setting, on top of the file as it is now
(`Settings::bring_changes`; what only makes sense together, as a window's width
and height, is brought together): the
app can be open twice, and a save of everything in memory took back what the
other copy had saved. A shortcut whose key the file gives to another command
is not saved, and the person is told: with one key for two commands in it, the
next read of the file would put these and others back to their defaults. Of two
acceptances of the terms the one of the newer version counts, and of the same
version the later one, as this copy's may be the older one from the earlier
folders. What a save does not change stays as it is written in the file, whether
this version of the app knows it or not, as a newer one or another tool may
write it; comments do not, and a list it changes is written as this version
knows it. The same holds for what a person or another tool wrote
there, for a returning symlink target, a mended file and a link pointed
elsewhere. Where the file is gone, all settings in memory are written. A running copy does not take up what
another one saves; two saves in the same instant are not serialized, so the
later one can miss the earlier one's change. Where no file was, a save
publishes without replacing one that appears meanwhile, then saves on top of
that one; on a filesystem that cannot rename
without replacing, it links the new file into place, which never replaces
either, and where it cannot link, the save fails. A save that replaces a settings file it cannot
read, or that is not valid TOML, keeps it as
`settings.toml.unreadable-…` beside it, so the defaults never take the
person's file: it links the file there, or, where linking is refused, swaps
it with the new file in one step. Where neither works, and for a directory at
that path, the save fails and leaves it alone. Saves replace the destination atomically and clean up only temporaries they
created. Failure to start a save worker follows the normal save-error callback
and releases its pending-write accounting.
Application shutdown waits up to ten seconds for accepted layout writes and
two seconds for settings writes, including writes from already-closed windows.
The wait tracks file workers, independently of their UI result handlers. A
write still blocked beyond that shutdown allowance may remain unfinished.

Themes are JSON files: twelve bundled into the binary and the person's own
in `themes/` beside `settings.toml`, read up to 256 KiB each (VS Code imports
up to 1 MiB). `settings.toml` stores only the chosen theme's id. A theme is
merged over the TOML table of the theme it extends, so one checked reader
(`design.rs`) builds every theme, and each mistake is reported with its token
path, which the JSON lexer turns into a line and column. A colour the theme
leaves out is then made from the theme's own (`themes/made.rs`, one table of
rules) when one it follows from changed; one that a theme in the chain chose
is kept. A colour written see-through counts there as it is seen on what it
lies on, but for a terminal's text a theme chose: its ground is made for the
text without its alpha. Dark and Light never pass through the rules. What
Settings and quick views make of a theme for their own page is in
`design/pages.rs`, made once a theme and kept; there too only a theme whose
files set a colour has its words made to read. The theme in use is
an interned `&'static` design behind a lock read once per lookup: views keep
calling `tokens()` and `colors()` as before, and a theme switch repaints every
window. The cost is that each distinct theme applied stays in memory until
the app quits, a few kilobytes each; the editor applies only on save. Terminals
take their colours and font from the theme when they are created and when
appearance changes, never per cell. They take a see-through colour as it is seen
on the pane; local ones tell their programs that ground too. What a cell's text
lacks in contrast with its ground is made up where the grid builds a row
(`view/readable.rs`), by look-ups in place of powers and without a memo, which
would not help where every colour is new. The cells, what is copied and the
accessibility tree stay as they are. The rule adds 1.7 ms to a frame of 29 ms
with a new colour in every cell, and 0.01 ms to a full redraw of 1.4 ms in a few
colours: medians at 240x80 in a release build, frames with and without the rule
alternating in one loop. The web address under the pointer (`view/address.rs`)
is looked for only while Command (Control on Linux) is held, in the rows on
screen. A click opens what the last frame underlined, whatever came since, so it
is what the person reads: never the target of a hyperlink a program put behind
other words, letters it hid, or an address cut off or covered by the pane's own
header, notice, tag or card. tmux gives back a wrapped row as one that ended, so an
address that fills its row goes on in the next one either way. Finding text
(`view/find.rs`) keeps no index: each letter and each step reads the pane's rows
anew through `Backend::read_rows`, 500 at a time and off the UI thread, up to the
newest row there was as it began, so output that goes on never keeps it from
ending. 12,000 rows took 54 ms at 80 columns and 121 ms at 200, and 1,000 of them
held the terminal's worker for 4.4 and 9.9 ms (release build on a Linux runner, 5
rounds). A search that is no longer wanted stops after its present part. Its
answer counts only while the session, the numbering of its rows, the pane and what
is selected are those it was asked from. Whether the place is in sight is decided
by the terminal's worker, in the order of the steps. What it finds is a `Selection`, which stays
on its rows as more output comes. The history of a session that has ended can't be
read, so there only the last screen is searched, in the pane that was pressed last.
The first screen of another window or session takes back what the bar said. Files are saved
atomically, and a theme that fails to read leaves Dark in use with the reason
shown in Settings.
The Appearance picker keeps each readable theme’s resolved colours and light
or dark type together. It refreshes those previews on opening Settings and
after a theme is created, imported or saved, without re-reading files on paint.

Agent Interface Core is reached only through a profile the service serves. The
`roster::profiles` adapter reads `agent-interface profiles list --json` and
`agent-interface profiles show --json`: one entry per profile, tagged `serving`,
`failed` or `inactive`; an entry in a state the app does not know is not
offered. A serving entry names the profile's API and tmux sockets. The
owner-only socket is the credential, so no key is read or sent. The socket
must be owned by the app's effective user with mode 0600, inside a directory
owned by that user with mode 0700, and the connected peer's UID must match
before any HTTP is sent. This authenticates the OS account, not an individual
process within that account.
There is no TCP fallback. Every request for a profile carries
`X-Agent-Interface-Profile-ID`, and a request that changes a record may carry
`X-Agent-Interface-Request-ID`, so a repeat after a lost reply gets the first
result. A repeat counts only from the same caller, with the same method,
target (query included) and body, and only for seven days after the ID's own time, so a retry resends
the request unchanged. The app speaks Agent Interface Core protocol 2, in which this
header is the only place for a request ID: a request body never carries one.
A profile served under another protocol version is refused as unsupported.
Conversation messages, redelivery, sheet feedback and Document publication
send a UUIDv7 here. Adding the same document again within six days reuses the
ID of a recent publication that Agent Interface Core took or did not answer, so a lost
reply cannot publish it twice. While one pane is adding a document, adding
the same one from another pane is refused, since its ID is kept only once
the first reply is in. When Agent Interface Core answers `409 request_conflict`,
the ID was already used for a different request and nothing changed: a
conversation message shows as not sent and takes a new ID for its next send
(unless a prior attempt was already uncertain, in which case automatic ID
rotation is suppressed so the person reviews first),
and a document addition starts a new request. A failed entry keeps the service's
`reason`, a sentence for a person that the workspace shows as given.

Desktop-only draft recovery (`desktop::drafts`) uses a typed opt-in allow-list
(`DraftKey`) covering the shared discussion composer keyed by stable artifact
ID, decision notes with non-empty text plus pending decision batch replays
(including option-only siblings), and live connection `Form::Revise` notes. All
other fields—including setup briefs, secrets, tokens, codes, identities,
`Form::Connect`, one-line inputs, terminals, and browser views—do not opt in
and never reach disk. A discussion about code is keyed by a hash of its worktree's
Git directory and folder, as text is taken before Core has given it an ID, and its
drafts lie in a file of their own (`drafts::code_store`), so that an app from before
them still reads the others. Those about videos do too, for the same reason
(`drafts::store_of`). A draft about code also keeps its place: the file's path in the
worktree, the lines, their side and commit, never what stands there. Drafts live
beside desktop settings in one owner-only (`0600`) atomic file per `profile_id` inside a `0700` directory
(`tempfile::NamedTempFile`, `sync_all`, and `persist`), never synced to Core,
storing only current text and minimal recovery metadata (monotonic per-profile
`edit_gen`, original revision and anchor metadata, and basename-only
dropped-image labels, with no edit history, decision question text, or image
bytes or paths). Typing debounces at 400ms with flushes on pane, tab, and
window close and `on_app_quit` (waiting for the serialized write lock). Each
save joins this copy's changes with those another copy of the app has saved
since, per entry and under the folder lock: a submission either copy settled is
never brought back, a second submission for the same item is refused before it
is sent, and when both edited one draft the later save wins. A refused message
keeps the entry's submission slot, apart from the draft, until it is retried,
edited or discarded. For discussions, pressing Send atomically moves the text
out of the shared draft into a per-message waiting entry
(`waiting:<discussion storage key>:<request id>`) in the same schema-v1 file
(flushed in the background right after routing), emptying other open panes at
Enter so newer typing never overwrites a waiting send. Living-pane ownership of
waiting entries stays in memory only (`live_waiting`), claimed on Send and
atomically when a pane restores unowned entries (`take_waiting`), so each
waiting row stands in one living pane at a time until that pane closes (or its
active send worker finishes without promoting); restored waiting entries appear
as **Not sent** under their original request ID without auto-posting, and Edit
or Discard removes the entry from the file. Directly
before the HTTP POST, the discussion send worker atomically promotes its
waiting entry into the single outgoing slot under the write and folder locks
(`promote_waiting`), verifying against the merged file that the entry still
exists and the slot is free (leaving it as a waiting entry on upload or
promotion failure). An unreadable file
is never overwritten, and quitting or closing the last window asks first when
drafts could not be saved. Before
dispatching any other allow-listed send, the worker durably flushes the exact
outgoing UUIDv7 `request_id`, lifecycle origin, and wire payload and aborts the
HTTP POST if persistence fails. Send outcomes settle directly against the
shared store on the worker independent of weak UI entity updates so closed
panes still clear confirmed sends while preserving newer `edit_gen` drafts and
uncertain sends. Every open pane follows the shared outgoing slot
(`sync_outgoing`): a refused or unconfirmed send without a row there gets one, and
a row restored from a record that is gone goes with it, so no pane offers again
what another one has settled. Live `RetainedConversations` caches remain revision-specific so
recovery displays the original revision without silent retargeting, while
`desktop::drafts` remains the single owner of the shared draft: UI-thread
mutations and post-settlement updates raise a `drafts::Changed` GPUI global so
shown conversations (and retained ones on activation or reveal) reconcile their
composer text, original revision, and notices against `(edit_gen, draft_present)`
without moving focus, opening a closed chat, dropping local attachments, or
interrupting IME composition (deferring reconciliation until composition ends).
Text edits and new sends compare against `(edit_gen, draft_present)` so a stale
pane cannot overwrite a newer edit or resend a cleared draft. Replay of
uncertain sends requires matching installation and lifecycle origin,
generation, request ID, target, and body within the UUIDv7 seven-day window,
and expired or mismatched entries disable blind retry and direct the person to
review the conversation, individual decision history, or connection history.

Connecting first reads the service's `GET /health`, which names no profile,
and compares its `version` with `MINIMUM_CORE` in `roster::profiles`, the
lowest Agent Interface Core the app works with, by semantic-version precedence. An
older service, including a pre-release of the minimum, is refused with both
versions and a request to run `agent-interface upgrade`; a missing or unreadable
version, or a service without `/health`, is refused the same way rather than
treated as compatible. The minimum is 0.5.9: Agent Interface Core and Agent
Interface release with matching versions, and each app works with the Agent
Interface Core of its own release or newer.

Connecting then reads `GET /api/profile` and compares the profile, the machine and
the service's `instance_id` with the entry just read. The instance changes at
every service start, so later checks on the same connection compare only the
profile and the machine, and tell by it that another run answers; the machine
ID fills the identity's installation and lifecycle fields used in
profile-scoped view keys. A saved workspace binds by
profile ID. A create checkpoint records the profile and machine IDs. The shell reply names
the profile and the service's run, so the profile alone is compared there.
`Connection::roster` reads the agents endpoint on that same binding. A failed
refresh must not present an old agent state as current. The core does not
depend on Agent Interface Core. The `roster::views` adapter reads and decodes view data;
`app::desktop::views` renders it in native panes and quick views.

The verified connection keeps the capabilities and `home` from that handshake for
as long as that run of Core serves it (`roster::profiles::answers`). All its clones
share them, so an app left open while Core is upgraded goes by the new one's answers
in every window, on the same connection: no pane closes. `Connection::health_within`
notices the new run by `started` in `GET /health`, new at each start, and asks
`GET /api/profile` once, within the same wait. The roster's passes and setup's Check
again call it. `started` is always read before the answers it stands for and noted only
once they came, so a restart between the two, or a failed read, has them asked for
again. Any verified reply of another run, a terminal's check too, replaces them as a
whole, so a capability that is gone goes; a reply to an earlier question than the last
one answered is left out. The machine's name stays as first read. A missing or malformed
list enables none. On the profile's home machine, Core 0.5.9 advertises the
20 v1 capabilities (`development_access_v1`, `swarm_access_v1`,
`swarm_access_running_v1`, `swarm_preflight_v1`, `document_streams_v1`,
`runtime_extras_v1`, `runtime_skills_v1`, `review_runs_v1`,
`setup_agent_mode_v1`, `code_conversations_v1`, `videos_v1`,
`conversations_changed_v1`, `conversation_request_ids_v1`,
`terminal_registration_v1`, `workspace_roots_batch_v1`,
`preview_browsers_v1`, `browser_release_expected_holder_v1`,
`browser_grants_registration_v1`, `agent_start_restart_registration_v1`, and
`home_moves_v1`). A joined Core 0.5.9 machine advertises only
`terminal_registration_v1` and `home_moves_v1` while forwarding document stream
routes (`/manifest`, `/html`, `/media/{id}`) to its home. Neither advertises
`conversation_body_refs_v1`. [Browser discovery](#agent-browsers) uses
session files and Core's browser records independently of profile capabilities.

`roster::profiles::access`
reads each configured agent's role (including role-less agents and `Reviewer`),
place and per-agent access record (its execution grants, each with an ID and
a `GrantStatus` — `ActiveInLaunch`, `Configured` for next launch when offline
or added after launch started, `PathMissing`, `RevocationPending`,
`RecordedOnly`, `Active`, `ExecutableChanged`, `KeyNotLoaded`,
`SshAgentUnavailable`, `ClientUnsupported` or `Unknown` — its repository reach, target scope and
capabilities, at schema version 2 and a revision) from the agents endpoint. A
folder grant's `entry` says whether it names a folder or one file, which is
only ever read; a grant whose entry is unknown or missing, or a file to write,
is shown and never sent. The adapter also
sends the Access pane's changes on the same binding, each through its own
route: a grant, a revocation by grant ID, a capability, one of the CLI's
extras (`PUT /api/agents/{name}/extras/{category}`), the target scope,
confinement and its skip-prompts flag, placement, and a bulk edit of several
agents (`POST /api/access/bulk`, answered per agent).

Access captures the name and registration on the control (`access::Chosen`),
including each agent ticked for a bulk edit, the agent whose mode or role is
being confirmed and the superior shown at confirmation. SSH uses the target
of the reviewed sign-in. The detail, list rows and controls naming another
agent use the registration in their GPUI element IDs. A press begun before
a replacement cannot finish on the new agent. A roster read that drops a
choice also invalidates a held Apply, Save or Done. Replacing the superior
closes a pending role confirmation.

Before a write that can carry a registration, its worker asks
`GET /api/profile/home` once on the same binding. Only
`agent_access_registration_v1`, `browser_grants_registration_v1` and
`browser_site_registration_v1` come from that answer. A joined machine can list different capabilities in
`GET /api/profile`. A capability absent from the home's list means names
only. On the exact missing-route reply
(404, `not_found`, `the API has no such route`), Access uses names only,
while Save and Done honor
`browser_grants_registration_v1` from `GET /api/profile`.
Any other failed read, unreadable list or wrong profile stops the write.
So does a missing registration when the home checks it, even for one of a
bulk edit's agents. These failures leave no write in doubt.

With `agent_access_registration_v1`, the path agent's
`expected_registration_id` goes in the query, also for grants and an agent's
GitHub identity. Removing a scope member adds
`expected_target_registration_id`. Adding one, placing an agent under another
and bulk edits put exactly the other names in `expected_registration_ids` in
the body. Revocation by grant ID needs no extra read. A
`registration_changed` refusal names the replaced agents in `agents`, or
means the path agent when absent. Access shows the refusal through the next
list read, even when that read closes the original form. Bulk replies keep
each refusal and each other agent's result separately.

The target scope of a team names everyone in it (`agents`) and, from a Core that
tells, those who are in because they stand below the agent (`placed`, swarm
members too). Core refuses to take these out by hand, so the pane offers no way
to; without the field nobody is in by place. Neither list is cut short. The
selected agent's own record (`GET /api/agents/{name}/access`) adds what the
list omits: Core's sentence for each capability, the mode's warning, and
`restart_context` alongside nullable `live_unsandboxed_skip_prompts` and
`skip_prompts_pending_until_restart` (`null` means unknown, never "no change").
From a Core that lists `runtime_extras_v1` in `GET /api/profile`'s
`capabilities`, it also carries `extras`: for hosted connectors, account-synced
skills, built-in skills and plugin tools, the saved choice (`enabled`), what
runs (`live`) and how far Core can hold the CLI to the choice (`control`, with
its `note`). These limits come from Core for each CLI version: the app holds no
table of its own, and the [guide](docs/GUIDE.md#allow-or-limit-cli-extras) lists
the versions checked. Each category defaults off. A missing or unreadable
setting or unknown control gets no switch. The pane shows Core's limits for
`partial`, `unsupported` and `unverified`. `not_present` means the CLI
lacks the category. Only an `enforced` control with `live: false` in
a launch known to run is shown as missing from the session. Without the token
the pane shows no **CLI extras** row and sends nothing for it.

Independently, `development_access_v1` enables the **Development Access** row.
The agent's own schema-2 record and mutation replies carry
`development_access`. The switch reflects `enabled` (off by default).
`live` describes the running sandbox and null never means off.
`available` and `note` describe the next start on the agent's machine.
Core selects the folders in `read_only` for reading and running tools.
The pane lists any additional write access separately under `writable`.
Tools needing credentials from
the owner's home or writes to their installation may fail. This setting
neither uses nor changes approvals to run commands outside the sandbox.

Without the token the pane omits the row and the client refuses the write
locally. Missing or malformed detail leaves the choice unknown and locked.
An unavailable setting can only be switched off. The owner connection sends
only `enabled` to `PUT /api/agents/{name}/development-access`. Core refuses
to enable it for an unsandboxed agent (`development_access_unsandboxed`).
Switching to unsandboxed mode clears it. Only the owner can enable Development
Access or a CLI extra. A manager with revocation authority over the agent can
also disable either. Both changes take effect at the next start. The restart
guard echoes Core's pending changes, including the category for each extra.

`swarm_access_v1` adds `swarm_access` to the agent's own record and mutation
replies: the Development Access, folders to read and repositories that the
members of the swarms it starts from now on begin with. `access/swarms.rs`
reads and sends it. The setting says nothing of the agent itself and takes no
part in the restart guard. `PUT /api/agents/{name}/swarm-access` replaces all of
it, so each grant keeps the JSON it came as beside what was read of it, and
goes back so: a grant or field of a later Core survives a change of another
part. A setting that is missing, or whose
switch or list is unreadable, is not known and never sent. The setting keeps
the revision of the record it came in, and a change names that one, not the
record's: `GET /api/agents` raises the record's revision without carrying the
setting, and an old setting sent at the newer revision would overwrite a
change made elsewhere with no `409 stale_revision`. Without the token the
client refuses the write locally.

`swarm_access_running_v1` says that the setting counts for the swarms that run
already too. `swarm_access` then carries `swarms` in every full access record,
the agent's own and a change's reply: for each, whether its members have it all
(`has_it`), a part or none, wait for it, or still have what was taken away
(`ending`), and what that is. `access/swarm_states.rs` reads the list entry by
entry and apart from the switch and the grants, so that neither costs the other
when it can't be read. A change never sends it. `SwarmStates` is one of three
things: read, not read since the agent was chosen, or in doubt, as the last
answer had no list that can be read or didn't come. `SwarmStates::after` is the
only rule for what stays known. What was read counts as it is, Core's own
`unknown` too; where that leaves open what is still there, what was known of it
is carried on without its count. A swarm that has or may have something outlives
an answer that says nothing certain of it, and of any other only its name and
its `older_copies` do: access from before the capability, which the setting
never takes away. `model.rs` calls the rule wherever a record arrives or fails
to; the agents list never carries it and keeps what is shown.
`views/access/swarm_lines.rs` has the order and the words, for the lines below
the settings and for the warning on the closed row. While a line is ending,
waiting or unknown, or the list is in doubt, the chosen agent's record is read
again with the agents list, and so it is for an `agent.access` event at the same
revision. An unknown swarm with older copies can stay so as long as it runs, so
it waits for the event. **Apply again** sends the setting as it was read, as any
other change, while an entry just read has `save_again`; neither the state nor
the reason decides it. All of it asks for the token first: an older Core never
gives the list, and would be asked for the record with every poll.
`state_row.rs` lays out these lines and the rows of **What a new member gets**.

`views/access/swarms.rs` draws it as **Swarm access** in the detail of any agent
that is not itself a swarm's. Each control sends the whole setting it was drawn
from with one part changed. It adds with the forms that Folders and GitHub have:
`views/access/adding.rs` names each form (`Slot`), what it offers and the grant
it makes. A form for swarms asks nothing of the agent's own grants or
repositories, as Core alone judges what a swarm may have. Core checks every
grant anew on each change and refuses all for one, so a saved folder whose
machine left the profile blocks every change that keeps it: **Remove all** sends
an empty list. A refusal stands in the row (`Pane::swarm_error`) until the next
change, in Core's words, as only they say which grant it was. For
`outside_workspace_root`, whose message names a field of the request, the pane's
own words name the folder that Core quotes. An overview keeps the setting shown, and as it depends on no machine, so
does a failed read.

`swarm_preflight_v1` lets Core say what a member of a swarm would get if the
agent started one now. `GET /api/agents/{name}/swarm-preflight` creates nothing,
but runs each tool in a member's sandbox, for up to 12 seconds, so it is for a
person to ask for, never a poll. `profiles::swarm_preflight` reads it, waiting 15
seconds and no longer than its caller still wants the answer. Core answers with
yes, no or unknown, or with true, false or `null`: both read as one `Answer`, of
which anything missing, unreadable or not known here is the unknown one, never a
no. A list that is missing is not an empty one, and an entry that can't be read
stays in its list as unknown. `swarm_preflight/rows.rs` puts the answer in rows
without a word of its own: what keeps members from starting, what they go
without, what is not known, what they have. Tools that stand the same for one
reason share a row, as does all that is not known for one reason. The network
has one reason for two answers, which goes only with one that is not a yes. What
would turn a tool on is a row only where the app has no switch for it, with
Core's command if a single one fits.

`views/access/preflight.rs` holds the words and draws it at the end of the opened
**Swarm access** row. `Pane::swarm_checks` keeps one check for each agent, asked
for by its button alone and read on a thread of its own, as the read can block
for seconds. A check remembers the setting and the machine it was asked with.
Each draw begins with `Pane::settle_swarm_checks`: when either is another by now,
a read under way is dropped, which stops it, and an answer stays but is drawn as
one from before the change. Another registration under the same name forgets
both. Nothing of it is stored, so it goes with the pane.

`cleanup_notices` reads what Core no longer uses and left on disk
(`GET /api/cleanup-notices`, empty from a Core without the route); the pane
reads it when shown and after a dismissal (`DELETE /api/cleanup-notices/{id}`),
not on each poll, and never touches the file itself.

`roster::profiles::ssh` uses the existing owner connection. Core alone
resolves SSH settings, contacts the server and talks to the owner's SSH
agent. **Add a server** probes `GET /api/ssh-identities?machine=ID` on
first use. A missing route disables the form for that connection. Opening
the row can also read identities to learn the platform for a missing key.
Neither read supplies the choice of key. After
`POST /api/ssh-destinations/check`, the form requests identities with the
original destination because an alias can select another SSH agent.
The check and single grant POST allow 60 seconds for server contact.
A refusal carries a `Reason`: `Github` (repository access applies instead),
`ThisMachine`, `IndirectRoute` (a jump host or proxy) or
`ProfileMachineUnconfirmed`. The first two, and a changed host key, stop the
form; the others leave it open for another try.

`views/access/ssh` keeps the draft in the pane. A sequence number rejects
late replies even if the owner edits back to the same text. Registration,
machine and input must still match the review at submission. The grant
carries the original destination, resolved account, host, port, complete
server key list and one selected identity. Only a separate confirmation
for another profile machine adds `confirm_profile_machine`. Generic grant
and bulk writes exclude SSH. After an uncertain write, the client reads
the access record and looks for the same grant. Further recovery reads
never repeat the POST. The list associates `ssh_last_refusal` with its
grant ID, or with the whole list when the ID is null.

`RestartContext` keeps the exact raw `serde_json::Value` received from Core,
including unknown `pending_changes` kinds and extra fields.
One shared guard check validates known fields (`registration_id`,
`access_revision`, `runtime`, `mode`, `next_account_id`, `launch_state`,
`launch_id`, `pending_changes`, and `revocation_pending`) across UI and POST
paths without rejecting future pending kinds.
In `views/access/restart.rs`, non-revocation changes pending on an identifiable
running launch render above the agent's folds with three explicit choices.
**Apply on next restart** keeps saved settings with no request.
**Ask agent to restart** calls `roster::feedback::tell_registration`
(`POST /api/messages` with `expected_registration_id`), displays the request as
asked rather than done, reports `409 registration_changed` plainly, and never
auto-retries uncertain deliveries.
**Restart now** lists all pending changes together, checks Core's 1–500
character reason limit while preserving typed text on errors, and calls
`Connection::restart_with_context` (`POST /api/agents/{name}/restart`) with
verbatim `expected_restart_context`, `resume: false`, `start: true`,
`LIFECYCLE_WAIT`, and no unguarded fallback.
Confirmation drafts clear on selection, tab, or registration change, while
in-flight requests, accepted jobs, and outcomes stay pinned per registration so
switching agents never unlocks a duplicate restart or drops a job ID.
`AgentAccess::pending_revocation` classifies the grants for the UI and
guarded POST. A restart can finish one or more pending SSH revocations
even when `pending_changes` is empty and `revocation_pending` is true.
The card names those servers and the pane keeps polling. A stopping command,
any other pending grant or an unexplained flag hides the choices. Only a
fresh detail read can release a retained hold. A command-only stop leaves
the agent running.
`409 stale_restart_context`, lost or job-ID-less replies, and terminal job
outcomes clear the stale cached context and hold actionable choices until a
fresh post-result detail read succeeds for that agent, never resending or
adopting history without a job ID.
Accepted jobs follow their returned ID through `Connection::agent_restart` on
the pane's existing refresh cadence, keeping accepted, completed, failed, and
unknown apart.
Per-agent request start sequencing orders same-revision overview and detail
reads so an older `ActiveInLaunch` reply never replaces a newer `Unknown`
status or pending revocation, while fresh conflicting overviews trigger detail
verification. If a later list arrives before the selected agent's detail,
Access verifies the detail. If another list overtakes that read at the same
registration and revision, Access compares the two lists' grant statuses by
nonempty ID before using the combined reply. A change calls for a fresh
verification because launch settings may have changed too. Otherwise Access
replays the accepted list over the verification reply, even if the grants
changed order. This keeps the list's newer fields and any retained grant warnings
while filling in settings only the agent's own record supplies. The two
together also restore a record that a lost answer had left read-only, if the
agent's own record names the listed registration. Incompatible
replies wait for the next poll or change. A change announced during a read
still gets a fresh read.
Core's restart-context and guarded-restart fixtures are vendored byte for byte
under `crates/roster/src/profiles/access/fixtures/`.
The pane reads an agent's own record on selection, on an `agent.access` event
with a newer revision for the agent named in the event (selected or not), and
for the selected agent after a resync. Access takes its overview from the
verified connection's roster worker. Each settled edit asks that worker
for a new list. `LiveAgents` excludes lists requested before the edit settled
across all panes on that connection, even if the writer closed before its
answer came. A pane that shows an older list marks it stale until the next one,
so a placement never sends a role or superior from before another change. The
same holds for a placement whose answer a newer list overtook.
Browsers, their grants and their sites name agents by name alone. When a name
gets another registration, Access drops the sites it had read, an open card and
refused adds that name it, and any answer to an order sent before that. It then
reads the browsers again. What such an answer confirmed still counts: a finished
sign-in is over. Until a new browser's card is read again, its sheet cannot tell
whether it was saved, so Discard waits. A manual
refresh sets the same cutoff only in the requesting pane. A failed read
leaves the last rows visible and marks the overview stale. While visible,
the pane polls every three seconds for browsers and open browser requests,
plus the selected browser's detail when the Browsers tab is open. Hiding
Access closes its browser stream. Showing it again opens a new stream,
takes the latest overview and refreshes browsers. As after any gap in the
stream, a read begun earlier is dropped, and Discard waits for the new one. It skips a timer poll
while an agent's own record is still being read. It refreshes
the selected record for missing consequences, uncertain grant or launch
status, pending changes and revocations. While **Docker and SSH** is open
with an SSH grant or a recent refusal, the same poll refreshes the agent's
detail. A refusal can change without a revision increase. An overview that
omits it preserves the last report for that registration until a detail or
change reply clears it, and so for SSH grants, which the overview never lists.
That there are none is said only while one of those replies, read whole at the
overview's revision, tells so; otherwise the row says that SSH isn't read yet.
Grants once read stay shown until the next such reply.
With `runtime_extras_v1` or `development_access_v1`, machine-dependent settings
can change without a revision increase too. The pane then also reads the selected agent's record on an
`agent.access` event at the revision shown, when the overview changes its live
mode, pending mode or machine, when its machine goes offline or comes back in
the roster's machine list, when **CLI extras** or **Development Access** is
opened, and once after a change that omitted an advertised setting. An event
during a read leads to one more read after it. The overview never carries
these settings, so it never clears them. A failed read and choosing another
agent do, until the next good read. A CLI
upgraded while its agent is idle and its machine online sends no event until
Core's next probe or launch; choosing the agent or opening the row reads it.
Switching mode first reads
its preflight, and choosing a role first reads that role's defaults. Access-record
writes return the agent's record, which the pane applies unless the one it
shows has a newer revision; at the same revision, a record without sentences
keeps those shown. Revisions belong to a registration: a name the list shows
registered anew takes the list's record whole, and the forms open for it
close. A record missing a required field or holding one of the wrong type is
merged as incomplete directly (retaining the max revision) and never written.
For a single-agent record read (`GET /api/agents/{name}/access`), an unreadable
success reply (`Error::Invalid`) or wrong-agent reply calls `apply_for` to mark
that agent incomplete (read-only at its highest seen revision), while other
read errors leave the shown record as it is, apart from CLI extras, Development
Access and what running swarms have. For access-record mutations and
bulk edits (`record_for` targets, not role/place, GitHub identity or browser
lifecycle writes), an unreadable success reply, wrong-agent reply, structured
`outcome_unknown` or `internal` refusal, or an omitted bulk-edit result
likewise calls `AgentAccess::mark_incomplete()`, keeping targeted agents
read-only at their highest seen revision until a fresh read replaces them (an
HTTP refusal with an unreadable error body falls back to its HTTP status
without marking the record incomplete). A connection lost or timed out before
the reply marks them incomplete too, since the change may have been made. A record that changed underneath
a write comes back with the refusal and is shown as it is now, with what
changed (or read-only if the stale reply lacks a complete record for that
agent). One function turns Core's refusal codes (`outside_authority` with
its reason, `outside_workspace_root`, `invalid_request`,
`machine_not_found`, `machine_unreachable`, `mode_incompatible`, a stale
revision) into sentences; any other refusal shows Core's message. `roster::profiles::browsers` reads and
changes Core's named browsers (separate Chrome profiles the owner signs in
to once and gives to agents through grants naming them, while the
`named_browsers` capability lets an agent give them out) on the `/api/browsers` routes,
and follows `browser.changed`, `browser.request.changed`, `agent.access` and `resync` on the push
stream on a worker of the pane's own while it lives. A browser says whether its
window shows on its machine (`window_state`: `shown`, `hidden` or `none`); a
missing, `null` or unknown value is read as not known and never costs the
record. No view shows it yet. The pane's Browsers view is one
column of cards drawn from the browser list, with only the chosen card open,
since one browser's detail is read at a time; a new browser is drawn as the
top card until it is saved or discarded. Save and Done send grants by name,
so `forget_forms` removes a name from both selections when the overview
reports a missing or changed registration, and from the new card's chips, as one
chosen while it is missing would hold for whoever takes the name. A browser's limits are sent whole,
only from a freshly read detail, with the `policies_revision` that detail was
drawn from as `expected_revision`. Agent Interface Core refuses a change to limits that
changed elsewhere since with `409 stale_revision` and the limits it holds now,
which the card shows (unless a newer read is already shown) with a line that
the switch was not made. A stale refusal it can't read
leaves those limits waiting for a fresh read. Orders to the browsers, their
sign-ins and the site requests don't share the lock of the changes to agents.
Agent Interface Core gives the browsers of one machine one order at a time, and
can take minutes for one, longer than a view, a window or a connection may last.
So `app::desktop::browser_orders` keeps them, one `BrowserOrders` for each
profile as reached from this machine (`profile_id` and `installation_id`), for
as long as the app runs: at most one order for each machine, the holds taken
back, which are over however long a list read before shows them, and what is
left to say. It only holds data: an order goes over the connection it was
pressed with, and every list of browsers or requests that Access or
`site_requests` reads whole tells it what is gone. Access, in any window, and
Waiting on You send through it and draw from it, so an order pressed in one is
under way in all. Orders to two machines, and a change to an agent, run side by
side. Declining a request doesn't take its machine's turn (`DELETE
/api/browser-requests/{id}` changes only Agent Interface Core's own record), so
it goes by the request: it waits for an order about that request alone, such as
its **Sign in**, and nothing else waits for it. The machine's other browsers and
requests rest meanwhile and say **Waits for** the one it is about, whose card
says in its head what is being done. Every view takes an answer into what it
shows. Only the pane it was pressed in (`views/access/browsers/orders.rs`) knows
the draft it was sent from, and closes that; it opens a card only if the person
opened none since the press, and never touches the notice on top, which belongs
to the agents' changes. A refusal, or a take-back that the machine has not
confirmed, stands in the form it was sent from while that is drawn, else on the
browser's card or the request's line, until the next order there. The new
browser's sheet stands for its browser's card and says the same; why a browser
was not made is the sheet's own. Those about a browser that nobody has seen are
counted beside Access in the status row, and Access then opens on its browsers;
a request's are not, as the request is counted beside Decisions. What was seen
is dropped when Access closes, and what is said of a browser once a whole list
no longer has it. That a machine is busy with another client's order is a
refusal like any other: Core's words are shown and nothing is sent again.
Without an answer in time, or with `outcome_unknown`, the order may still have
been carried out: the same place then says that this is not known, but for a
site added always the browser's card, as its line is not drawn while a sign-in
is under way. **Take it back** ends the hold it was pressed on (`DELETE
/api/browsers/{id}/hold`), which has to be listed still.
With `browser_release_expected_holder_v1` in the profile's capabilities it
carries that hold's start as Core gave it (`expected_holder_since`), so Core
answers `409 conflict` and ends nothing once another hold stands: the view says
why, and the read that follows shows that hold with a button of its own. A
service without the capability ends whatever hold it finds. **Save browser** and
**Done** name the agents chosen. With `browser_grants_registration_v1` they also
carry the registration each was chosen as (`expected_registration_ids`), so Core
answers `409 registration_changed` and gives nothing once another agent has one
of the names: the view says who was replaced, takes them out of the choice and
reads the agents again. A service without the capability gives to whoever has
the name when the request arrives. Each machine's default
signed-in browser (`is_default`), and a named browser once it has a
`sites_revision`, is given site by site, never whole: its card lists its
sites with the agents of each, sent per host with the `sites_revision` the
card was drawn from, and with the registration of the agent just added
(`expected_registration_ids`, that one name only) where the home lists
`browser_site_registration_v1`, so Core gives the site to no other agent of its
name; and the agents' open site requests
(`GET /api/browser-requests?state=open`) with Sign in, Decline, and Done
or Cancel while the owner signs in. After each poll a separate read, so a
slow one holds up nothing else, reads the sites of every browser given site
by site for the agents' Browsers rows, but only of a browser whose listed
`sites_revision` differs from the one last read (or that lists none). Waiting on You shows the same requests from
`app::desktop::site_requests`, one source per verified profile connection
that reads them again on `browser.request.changed` and `resync`, and on
every `browser.changed`. The same source keeps the signed-in browsers that
agents hold on every machine of the profile (one `GET /api/browsers`, each
with its machine, its holder and since when), read on those events on their
own, whether or not the requests can be read, and again shortly after a failed
read, for the agents panel, the new-pane chooser and the Browser views
watching them.

With `browser_handover_v1` in the profile's capabilities a hold can go to the
person and back, and its `holder.handover` says where that stands (`asked` or
`with_person`, and since when; a state this version doesn't know is none).
Without the capability the field is dropped as the list is read
(`held_browsers::held`), so nothing below happens. `app::desktop::handover_requests`
keeps what the app does about it in that same source, and draws the cards in
Waiting on You: the browsers whose agents ask, on any machine, and those the
person has the window of here. Why an agent asks is only in the browser's own
record, read once for each asking when a card or a view first shows it. The two
steps are `POST /api/browsers/{id}/handover` and `.../handover/done`, only for a
browser on this machine, one at a time for each. They carry the start of the
hold (`expected_holder_since`) or of the handover (`expected_handover_since`)
the person saw, as Core's own text, so a press never reaches the next one. Each
press sends one request and the app never repeats it. Whatever comes back but a
success, a lost connection included, `GET /api/browsers/{id}` is read and
decides: a step it shows as made is taken as made, else Core's reason is shown
until the handover changes, and the person may press again. The waits, 90 and
135 seconds, outlast Core's own.

The pane applies each reply as Agent Interface Core returns
it and reads again; it never changes anything ahead of Core's answer, leaves
authority checks to Agent Interface Core rather than client-side role filters, renders
Core-reported machine names or IDs instead of synthetic local host labels,
preserves failed form drafts with inline refusals until confirmed success, and
fails closed across the whole access record when the record is incomplete, uses
an unsupported schema version, has an unknown confinement mode or omits a
required capability key, while locking only the affected control, row or
section read-only for an unrecognized role, scope, reach, extra capability key,
grant, folder entry, status, access level or malformed GitHub identity (never sending unknown
values back). A readable grant whose status is unknown can still be revoked,
which only narrows access. Role and placement are offered
for change only while the agents read is fresh, as placing sends the
superior from that read. Its agent list
separates `Reviewer` agents into a dedicated `REVIEWERS` group, and its main
agents list puts the agents the workspace's live roster shows running first,
so none of them is folded away. Jump opens it as the status row's Access quick
view; it never opens in a pane. Each Unix request owns a short-lived runtime and
connection so timeouts cancel all associated work; long-lived SSE streams use
cooperative cancellation (`StreamCancel`) instead of periodic idle polling.
Selection changes coalesce and cancel obsolete request chains. Views and
empty-pane choosers hidden by an expanded pane pause their polling. So do they,
and the chooser for attaching a session, while their window is hidden,
minimised or fully covered. Shown again, polling sources and choosers read at
once; a parked immutable Document revision already loaded and served stays
retained across hide/reveal while its metadata-only history check resumes
polling and explicit Refresh still forces a fresh body read; an open workbook
draws what it already has until refreshed. A pane's view source starts paused and reads
first in the frame that places the pane, so a pane made in a hidden window
reads nothing until it shows. A Reports view's source also pauses while Sheets,
Plans, Interactions or Reviews draws over its record feed. The feed reads at once when a
feed section is chosen again. The choosers redraw only when a session or
Team read changes what they list. A window hidden
that way keeps its panes' Document pages. A pane the layout hides keeps its
open Document's page hidden. Revealing a
chooser refreshes session availability and Team data, preserving its text and
selection while those reads finish. Agent Usage refreshes every 15 seconds.
Skill previews keep their 256 KiB limit.

The desktop schedules automatic Core reads through `desktop::profile_reads`.
These include agent cards, the card beside an agent's name, account counts,
refreshes and sign-in status, request lists, Access, Connections, Plans, Interactions, conversation page refreshes, Document
revision checks, the Sheets shelf, chooser lists, browser pages, restart
history and machine upgrade and leave status. Streams and the roster keep
their dedicated workers. A silent service can
hold four reads for their full deadlines without occupying GPUI workers or
another profile's readers. Each profile ID has one FIFO across windows and
fresh handshakes. Only scheduling is shared. Each job keeps its own verified
connection and the view still coalesces refreshes and rejects stale replies.
Workers start on demand, up to four per profile. They skip abandoned reads,
retire after a minute idle and remove the queue when the last worker leaves.
Detached waiters for view-specific reads use weak view handles to discard
queued work once the view is released; a hidden view keeps what it asked for.
Plans and the card beside an agent's name also end a request under way once
its answer is no longer wanted, which frees its reader. Chat also uses the profile queue for two automatically
retried writes. Read markers and worktree registration keep their receivers
after chat closes so the writes can finish. An agent's start, stop, restart
and removal run on a thread of their own (`views::apart`), as do a revoke and
a bulk edit in Access, the orders to signed-in browsers (`browser_orders`),
removing an account in Usage and reads of restarts on offline machines. So do
the long requests of Machines (`machines/home_move.rs`, `request`): the check,
start and cancellation of a move of the home, the deletion of a copy it left,
the check and start of a replacement, disconnecting a machine, leaving the
profile and continuing offline. Other manual actions and pin batches
stay on GPUI's background executor.
Leave status reads can outlive the view so pending operations can settle.
If the OS refuses a new worker, that read fails immediately through the
view's usual failure and retry path.
GPUI tests run the same jobs on their simulated executor so that draining
it accounts for completed reads. The Linux starvation test submits directly
to the production queue and checks progress on the real GPUI executor.

The service also pushes agent state changes on `GET /api/stream`, as
Server-Sent Events. One reader (`Frames` in `profiles/stream.rs`) takes every such
stream of the service apart, and a line or a frame's data over 64 KiB ends the stream.
`Connection::watch_with_cancel` follows this one on a worker of its own.
An `agent.state` (state, reason, since and the issue the agent works on) or `agent.changed` (what an agent waits on, its background counts and its
held and waiting deliveries) is applied to the agent with that name and
registration and published at once, before any read; a state just reported is
no longer stale. An `agent.browser.changed` event carries no registration and
updates an agent already in the roster by name, and so does
`agent.preview_browser.changed`, which is asked for only from a Core that lists
`preview_browsers_v1`. A `presence` event (the owner's presence, chosen in the app
or elsewhere) replaces the roster's presence the same way, unless its `set_at`
is older than the presence held or missing while the held one has one, so a change replayed over a newer read keeps
the read. A `current_issue`
of `null` means the agent works on no issue. An older service sends no `current_issue`, so its new state also asks
for a read behind it, which corrects the row's issue number. A `run.changed`
event holds the whole run. The stream's worker leaves it (`Shown::told`) for the
roster worker, which owns the runs (`Book::apply`) and publishes them without a
read: a queued or running one enters the active runs, one that ended goes to the
finished ones and stays there whatever an older frame says. What was told of
when a pass comes to the runs is taken in first, so the list, which is newer,
replaces it. A run told of from then until the list is there is taken in after it,
as the roster does with its changes. When the source ends, its stream ends first, so
the worker still keeps every run that was told of. It begins no read then, though the
stream asks for one as it ends. The opening
`hello`, `agent.place`, `agent.access`, `agent.restart` (each step of an agent's own restart),
`resync`, a run in a state this app doesn't know or without a valid ID, and a change
for a registration the roster doesn't hold or can't be read each ask the roster
worker for a read. An `agent.access` at a revision the list already holds asks too: the
revision counts the record's edits, and Core repeats the event when a launch changes what
the list makes of it, such as the mode a session runs in.
A new place or access is read at once: the state and the runs of an agent that was
started or moved show before that read, and only the list says in which mode it runs and
on which machine. Any other such read begins five seconds after the end of the last one
at the earliest (`APART`), so that many changes together, or a stream that breaks again and
again, don't fill a slow line with whole lists. What a person does
(`read_now`, a window that shows again) is read at once. So is a restart that the
last list doesn't tell of as it is: the list has a restart only while it is under
way, a pane asks how it ended only once it has seen it there, and a pane on another
machine opens again only after a newer list. So a step of a restart is read at once
until a list holds that restart, and its end always. While the last list holds any,
the stream's opening and its end, `resync` and a frame that can't be read
(`Change::Read`) are read at once too, since the restart may have ended unheard. A restart that begins and ends between two reads, while the stream is
down, is not seen. Runs that come while a read is due don't put it off. A read that was out when a change
arrived applies that change again to what it read, so an older read never puts
an older state back on screen. A service that does not know a kind ignores it.
No cursor is kept, so a stream opened again starts with a read. The worker
combines requests pending at the start of a read and keeps requests that
arrive during it for the next pass. A stream that
breaks, or stays silent for 45 seconds against the
service's 15-second heartbeat, is opened again two seconds later; a 404
stops the worker. Without the stream, the roster is polled as before. While
the stream is open, from its first frame until it ends, the next read starts
15 seconds after the start of the last good one instead of two seconds after
it ends (a pass whose roster, swarms, machines or runs list could not be read
is still followed by a read after two), because agents leaving the roster, a change of issue
without a change of state, `state_source` and its evidence, swarms and machines
are not pushed. Fifteen seconds is the service's heartbeat and half the 30
seconds after which a roster or runs list stops counting as current. When the
stream ends, the worker reads, by the same rules, and polls every two
seconds until it is open again. While no navigation window of the app is visible, it reads every 15
seconds instead, and at once when one shows; the stream is followed as before.
A change read then redraws the windows only when one shows.

Each agent in the service's list may say what it waits on outside itself and
how many runs (reviews, builds, tests) and processes it has in the
background; an older service has neither field, and the app then shows what
it showed before. The shared sidebar row for agents and swarm members shows the
agent's nonzero running and queued counts from its roster entry. The counts are
still current when only the foreground state is stale. An offline row or an
unavailable roster suppresses them. Each icon and number fits or hides as a
unit, and an idle or stale agent with runs of its own shows the waiting
symbol, a ring with pause bars, at any width.

After publishing each roster, the worker reads the active runs with
`GET /api/runs`, but only while an agent reports queued or running runs or
some were active at the last read or since. The new list is published at
once; then each run that has left it is read once by its ID, and kept when
it has ended, newest first by end time and at most 32. The service lists
only active runs, so the history holds only runs the app saw queued or
running and then read after they ended, or whose end the stream told: at most 8 lookups per list read, all
within 5 seconds of the list read starting, each runs read waiting at most 3
seconds. To keep it across a restart, the worker writes the kept runs' IDs,
newest first, to `${XDG_STATE_HOME:-~/.local/state}/agent-interface/finished-runs/`,
one owner-only file per profile, whenever they change; under a lock, a save
keeps the IDs another window's worker kept that this one neither holds nor
dropped among its last 64, and
a save that finds the lock busy waits for the next roster read. At its next start it
reads each of them again by its ID, within the lookups and seconds the list
read leaves and not while the list can't be read, keeps those that ended, drops one the service answers 404 for, and
tries one that couldn't be read again after the next roster read, keeping
its place in the file. One that has just left the list and couldn't be read is
kept and tried so too, first in the file while it is still to be read. Without the stream, a run that starts
and ends between two reads is not recorded. Once the list has not been
read for 30 seconds, whichever read failed, its active runs are no longer
shown; the 30 seconds run from the roster read that the last good list
read followed, so the runs stop showing when the roster does, or from the
stream's first run when none was active before it. While the profile's
home is away the roster stays, so that time doesn't count. The next good read
shows the list again and still finds the runs that ended meanwhile. The
runs ride the roster update to `LiveAgents`, which the Team rows, the sidebar
and the agent card read. Between the roster and the runs, a good pass asks
`GET /health` anew for `tmux_mismatch`, for at most two seconds: a slow answer
never holds back the roster, one that fails leaves what was said before, and
the windows are woken only when that changes, or when another run of Core
answers (`BoundRosterUpdate::core_run`): what it can do may differ, so
`LiveAgents` raises its revision and each view is drawn anew.

The explicit `app::roster::BoundRosterSource` owns one connection for its entire
worker lifetime, with a private coalescing cache. Every update carries its
verified identity and typed failure; a failed read retains only that worker's
previous metadata and its times, marked stale: when the last good read was asked
for (`Snapshot::asked_at`) and when it was through (`observed_at`). A running worker cannot
be rebound. Dropping it interrupts the polling wait, stops the stream worker
and joins its bounded in-flight request, so UI owners must dispose of it off the UI thread.
Desktop status observations are owned by explicit `LiveAgents` handles passed
from each window to its views and child readers. A weak source registry shares
one live poller per verified profile identity and connection. Closing the last owner
releases its cache and disposes of the poller off the UI thread. Deferred wakes
refer weakly to their original source, and bound updates must match that source's
identity. Failed reads keep the last roster for 30 seconds while the poller
retries; after that they hide its active rows and show unavailable status
without changing another source's attention state. That status appears in the
sidebar only and never takes space from a pane, so it cannot resize a session.
When the read could not be made (a timeout or no connection), unlike a
refusal, the AGENTS and CONNECTIONS headers say "not answering" when there
is room beside the name. The agents row says how long ago the last good
read was. A view's banner over its last
data says the same.

When a visible workspace loses that roster or opens with a profile lookup
that returns `NotRunning`, `desktop/core_service` watches this computer's
service. Windows share a watcher and pending request by the service socket
from `Client::machine`, including for profiles whose home is elsewhere.
Two checks three seconds apart must find the socket missing or refusing a
connection. A listener that says nothing still counts as listening. The
installed command must meet `MINIMUM_CORE` and report an explicit null or
final upgrade in `upgrade --machine --status --json`. The version and
upgrade commands share five seconds. Losing the last interested window
cancels a background check. Cancellation or timeout ends only the direct
child of that check.
Only a press sends setup's shared request, after checking again on the
worker. The upgrade can still change between that check and the request.
Setup keeps its own conditions for starting. A returning listener clears
the offer and the previous outage's request ID. While a start is in
flight its worker owns that ID until it answers. A new watch after a gap
discards the old retry ID. Bound panes continue their own retries. A cold
workspace retries on finding a listener, including one already seen in
another window. Its watch stays through that lookup so the same listener
cannot trigger another retry if the lookup still fails. Another listener at the
socket (`Machine::bound`) is a return of its own, even if no check saw the
service stop between the two.

No global selected source supplies
status to readers. Authored records and historical events never update this model.
`roster::views::content` reads report pages, individual responses, Document
revisions and Decisions through a captured connection. It delegates member,
Team, Policies, Skills and Activity requests to `roster::views::bound`.
The Team pane takes its standing members directly from the verified
connection's roster worker. Each full response has a sequence assigned at
request start, so a change in lead or role reaches Team even when sidebar
status stays the same. Team uses the other bound views' reconnect message
on a binding refusal and keeps the last rows. The worker decodes the Team and Access records
separately from the sidebar and shares them across windows. Both the HTTP
read of `/api/agents` and the sidebar decoder use Team's 4 MiB `VIEW_LIMIT`.
The optional swarm and machine replies keep their own 1 MiB limits.
Documents takes its writer choices from listed and pinned author IDs.
Responses and its unread count read answer pages independently of the
roster. The filter combines page authors with configured names from the
shared roster, including swarm members. Responses takes the current listing
on construction because a visible quick view can open without a wake.
The first roster updates the choices and CLI badges without a page request.
Responses keeps the last successful author list across roster read failures.
Only a registered author's matching registration ID can supply a badge,
since a name can be reused.

Visible Documents, Sheets, Responses, Decisions (including history) and Plans
share one `/api/stream` subscription per verified connection across windows
(`desktop/views/lists.rs`). Hiding the last list stops it. Before `hello`
and on disconnect, the lists poll every three seconds, Plans every twenty.
Short-lived connections reopen after two seconds, doubling the wait up to
thirty seconds. Thirty seconds connected restores the initial delay.
Showing a list asks for a full read. When a read began before the pane
joined a live stream, a catch-up read covers any change missed in between.
The first change reads immediately. Further changes, including `hello`,
`resync` and catch-up requests, share one read per three seconds (five
for Plans). A running read can still land before the trailing refresh.
While connected the safety read runs every minute. After a failed read,
including a failure to load the focused plan or its finished direction,
the same timer retries at the polling interval until a read succeeds.
The next safety read is a minute after recovery. Even
at the same revision a dependency, name or delivery can have changed.
Each pane compares names by registration ID between successful shared
roster reads. The first good read sets the baseline. If any existing
registration changes name or disappears, each visible list refreshes
once. A pending reply can introduce an author absent from the displayed
rows. New registrations alone trigger no refresh. Badge reads and the
open Document's revision check keep their own schedules.

Local Document reads always use the streamed route over `transport::local` with
a 95-second no-byte stall guard (no total deadline). Only peer-shared revisions
(`origin` present) fall back to the single-JSON route with its wire limit and
digest validation. `roster::media` provides a transport-independent 64-bit ranged
media reader (`Media::open`, `Media::read`, `StreamCancel`) over the same
transport, for a Document's linked media and, through `Media::open_video`, for
the file of one version of a video, which the player reads. Transport
failures remain typed and invalidate the whole read even during optional
metadata enrichment. Each observation retains its full identity and request.
Bound reads use the socket captured by their connection.
`app::roster::BoundContentSource` owns that connection for its lifetime. Selection
changes invalidate pending results and in-flight generations; a satisfied
immutable Document revision stays retained across hide/reveal while its
lightweight history check continues polling and explicit refresh forces a new
body read, whereas a failed or interrupted Document read still retries on reveal.
A read the source no longer wants
stops waiting within a quarter second, unanswered and reported as cancelled, so
the next read starts without waiting out the old one's deadline; a Document
still open keeps its full wait. Writes are never stopped this way, since a
write stopped in flight would leave its outcome unknown. Its wake callback
belongs to the original owner. Dropping the source waits for its in-flight
request to stop, so UI owners must drop it off the UI thread. A view redraws when a read changes what it
draws. The Sheets shelf, Accounts, GitHub and the selected agent's SSH
record compare completed reads, including changes in errors, freshness and
pending actions. Hiding its source drops a read still pending and
discards one that lands, keeping the last data shown; showing it again starts
a fresh read. Work a view started that finishes while it is hidden, such as
a send, an agent action or an older page, is kept and drawn when it shows.
Ages and day names it shows ask for a single redraw when their
text next changes.
They do not start services or configure runtime accounts.

`roster::library_snapshots` reads shared Skill and Policy catalogs using one
verified connection. Each selectable artifact retains its catalog identity and
connection; opening it selects a version and fetches that exact revision,
checking the revision ID and SHA-256 digest before exposing text. Source paths are
display metadata and never authorize local file reads. Cancellation and binding
refusals stop the chain. Repository and runtime-local skills are excluded, and
native library navigation remains separate from this reader. Catalog policy
rows retain `latest_revision_id` and open that exact revision when supplied.
`Artifact::save_policy` sends `PUT /api/policies/{artifact_id}` with the draft
text and the displayed revision as `replaces`. A matching policy response
identifies the snapshot to read for text.
`Artifact::delete_policy`, `DELETE /api/policies/{artifact_id}` on the captured
identity: it retires one of the owner's policies (answered with JSON `null`,
closing the reader) or restores an edited built-in one (answered with the
default `text`, shown in place while reading the returned revision), while an unreadable success reply surfaces as `outcome_unknown`.
The catalog's `built_in` hides both actions for an unedited built-in default,
and `has_default` selects between **Restore default** and **Delete**.

Disposable Unix-socket checks cover the handshake, follow-up request headers,
independent roster
workers with delayed responses, stale-cache ownership and replacement refusal;
these checks do not establish complete runtime or application profile isolation.

Native readers, decision cards, account dialogs and workspace detail views
use the same selection code. Each view collects its visible text blocks in
reading order and routes copy commands to the active pane or dialog.
Sheet notices have their own text selection. Selecting cells returns copy
to the grid. GPUI text layouts map pointer positions to UTF-8 offsets, snapped to grapheme
boundaries. Copy uses the displayed text; selection resets when that text changes.
Native Copy and Select All menu actions follow the focused field or reader.
On macOS, Cmd+C and Cmd+A go to an HTML Document's page whenever the page is
the window's first responder, even while GPUI focus stays in its conversation.
Native Markdown copying preserves authored link labels and restores abbreviated
bare addresses to their full URLs. Native links open only HTTP and HTTPS destinations; other schemes and
document anchors remain plain text.
Inline highlights use a sorted boundary sweep with active counts, preserving
nested formatting without rescanning every mark for each span.
Markdown nesting beyond 32 containers falls back to the complete source text,
bounding parsing, element-tree rendering and destruction. URL recognition scans
forward and closes each link by replacing only entries within its own label.
Parsed blocks are kept by source text in a per-thread cache bounded at 8 MiB of
source, dropping the entries used longest ago when full. The cache skips a text
over 2 MB, so most readers parse it for every frame. A hit in the cache skips
parsing: a 40 KB document costs about 18 µs to look up against 555 µs to parse
(release build, measured 13 Nov 2026 with a since-removed test). Table columns
share the width by their longest cell.
The colours of code are made with the blocks and kept with them
(`views/markdown/code.rs`), so blocks used again bring their colours along.
`code-text`'s `Language::named` takes the language from the words after the
fence. This runs on the interface thread before a text is first drawn, so at
most 16 KB of the code in one text is coloured (`COLOURED`), a block whole or
not at all. Code without a known language stays plain, and so do indented code,
HTML shown as its source and a source nested too deeply to draw. The code of a
text over 2 MB stays plain because it would be coloured for every frame, and it
does so in a conversation too, which keeps the blocks of a message of any size
itself. An answer that Core sends as blocks has plain code as well, since those
are made again for every frame. The cache counts only the source; each coloured
piece takes 24 bytes more. GPUI lays out every change of colour as a run of its
own, and on a Mac that made the first frame of a block of 16 KB some 20 ms
longer. So code is laid out without its colours, as plain code is, and
`views/markdown/painted.rs` gives them to the letters in sight when it paints.
`views/reading.rs` names the colours of tables, code, quotes, rules, links and
selection once; native Markdown draws from it and the stylesheet for HTML
documents is generated from it, so both surfaces show the same element alike.
Its `colour` says what colour a word of code has, for Markdown and for the code
view; an HTML document's code is not coloured by it.
WebKit handles those selectors through the macOS responder chain, without a
clipboard JavaScript bridge.

A started agent's CLI learns the terminal's colours once Interface attaches;
attached clients continue reporting their current defaults. A CLI that caches
colours at startup may need a user-requested restart to adapt
to a later appearance change; Interface does not restart it or reinterpret its
explicit RGB output.

File pastes and drops share the terminal's bounded input queue. Copied file paths
take precedence over Finder display names and are quoted for terminal input.
For an attached agent, the terminal reads the bound profile’s
`GET /api/agents` roster at the gesture. A sandboxed agent or one on another
machine gets an owner-only `POST /api/agents/{name}/files?name=FILENAME`
through the verified profile socket. A worker reads one regular file at a
time, limits each to 32 MiB, and sends raw bytes with their media type and
a percent-encoded basename. Clipboard image data uses the same path without
a temporary file. A lost reply, 503 or 504 gets one retry with identical bytes
and the same per-file UUIDv7, if the destination is still the same by then. Other refusals stay in the terminal notice.

The service owns placement and launch lifetime. It exposes no launch ID on
this request. The client checks the original terminal view, pane, profile
connection, registration, mode and machine before queuing the quoted paths from
validated 201 replies. It never redirects a result to the new focus or
falls back to a local path on failure. Watch-only views cannot upload.
The next view of a pane that is opened again says that files still on their
way were not pasted, until it is clicked. Neither that nor what the pane says of
typed input that was not sent hides the other.
A key that the lost view's full queue refused is said there as not sent.
When an agent stops, `LiveTerminal` lays out the terminal's notice and the card
in one column so the notice clears the card at its actual height.
Ordinary shells and local unsandboxed agents retain local paths.
An agent needs a recent roster observation. A local path requires a known
local placement and unsandboxed mode. An upload requires the registration
ID and either a sandboxed agent or a remote destination. An unavailable
roster or a missing required field stops the transfer.

The macOS adapter accepts file URLs and raw PNG, TIFF and JPEG drags. Raw images
are checked against those formats before constructing a decoder and staged as
PNG in a private temporary directory. Image file URLs from any folder are also
received as PNG at drop time, because access granted to the app need not extend
to an already-running terminal process. Mixed drops preserve file order and
ordinary paths. Drops are bounded to 64 files and 64 MiB of encoded images; each
decoder has dimension and allocation limits and applies EXIF orientation. Staged files are deleted on
cancellation and retained after an accepted drop for the receiving program to
read. This is invoked only by a user drag, with no screenshot monitoring.
A drop no view takes is logged (`file_drop_refused`, with the file count), to
tell it from one that never reached the window. A drop that misses every pane
of a terminal, on its inset or a divider, goes to the pane that has the keys.
On macOS the patched Wry view unregisters a document’s dragged types and
declines file and image types in WebKit’s separate `_hitTest:dragTypes:` hook.
Other drags, including in-page text drags, still reach WebKit. This
per-view setting survives page reloads and reattachment. The window routes
drops over the entire page, including floating inputs above it.

Agent views cache unchanged render trees; data, size, focus and appearance
changes invalidate them. Visible working and starting indicators animate using GPUI; other states are
static. State labels retain the distinction between starting and busy, and
between blocked and waiting for a person. Each connection-owned roster worker reads
immediately and then two seconds after each completed request, or 15 seconds
after the start of a good one while the push stream is open, or 15 seconds
after each while no navigation window is visible. After a good
roster it also reads, all at once, the swarms that have not ended (`GET /api/swarms?ended_since=` a time far ahead, as ended ones pile up and none is shown here) and the profile's machines (`GET /api/status/services`), each waiting at most ten seconds, and the owner's presence (`GET /api/presence`, waiting at most two seconds; a service without it, or a presence that can't be read, hides the status row's presence pill without failing the roster, while a refused binding fails it as on every read). Swarms arrange agents in the
navigation panel alone, folded under their initiator; machines are a tag in the panel and groups in the Team view. Team and Access leave out the agents swarms brought, told from an agent's own record (`is_swarm_agent`: a swarm role and a `swarm:NAME` tag) and not from the swarms list, so a failed read of that list shows or hides nobody there. Access keeps their records, since a browser given to one is still taken away in its Browsers tab. A failed swarm read clears swarm folding and a failed machine-status read clears machine reachability (`status unknown`) without marking agent
states stale; remote agents still carrying `machine` from `/api/agents` keep their machine tag. Machine IDs are compared in full against the connected profile's local machine ID; names are display-only. The panel lists every agent in one tree (`agent_groups::tree`, a pure function of the roster, swarms and runs): an agent on another machine carries a tag with that machine's name, which reads `name · offline` when the machine is offline or not in the profile, with its last-seen age on hover; an offline agent, on this machine or another, keeps a row only while its active reviews or swarms need one, and on another machine it is a dimmed row sorted last unless something under it lifts it, and an agent's active review runs, its browser and its swarms with their members fold under it. With no row to show, the panel counts the agents of `LiveAgents::offline` that `known` calls offline too, and that line opens Team; a roster that was not read gives no number. The panel and Team view surface stale `state_source` observations with their evidence, and offer Start, Stop and Restart directly through the profile service, reporting the service's refusal reason when a machine cannot be reached.

The same swarms response supplies optional integration stages. The roster
decodes known stage codes independently of each swarm’s identity. While the roster is current,
`LiveAgents` formats and caches each swarm’s label from its stage, queue position,
merge step, stall detail and elapsed time against the supplied limit. The sidebar
reads the cached label. A change in the displayed time triggers a redraw even
when the response is identical. The existing
running-swarm filter also applies to swarms reporting a merged pull request.

Each window remembers the swarms it has seen running; when a
readable list stops naming one, it closes the tabs still named after that swarm
whose every pane attaches to a session seen in that swarm, on its tmux server or, for an agent on another machine, through the workspace's own profile. A failed or partly unreadable list never counts as
a finish, and a swarm that ends while the app is closed leaves its tab. Its live model
constructs each agent's status, label and ordering once per observation; windows,
navigation badges, choosers and information views retain that connection's model.
Shared UI components render its symbol, colour and label. Roster changes
invalidate retained view painting even when an authored record or plan is held
open. Offline stays distinct from idle; an unavailable roster suppresses working
indicators rather than presenting cached observations as current. Requests on
a profile connection have a fifteen-second deadline, and longer ones where
Core itself takes longer: three minutes for starting, stopping, restarting or
removing an agent and for access changes that may stop one, a little over five
for checking, starting or cancelling a move of the home and for deleting a copy
it left, a little over six for removing an account, and the fifteen
minutes Core allows a checkout on top of a first start in a repository. Right after an agent is removed, a profile's agent list refuses
reads until its next refresh, so the roster read tries again every quarter second
for up to ten seconds. Team follows the roster. Agent-card metadata still
polls every three seconds. Activity's historical spans
remain separate from its current-state labels.
Team-wide libraries (`roster::views::library`) are gathered from per-agent
reads, the store, each agent's skill preview and its brief, for at most 32
agents per refresh. File-based skills merge by path. Skill paths and tag
membership use indexed lookup. The connection keeps `runtime_skills_v1`
from `GET /api/profile` as it does other profile capabilities.
Only then does `Loadout` read `runtime_skills` from those same previews.
An omitted `runtime_skills` field decodes as an empty list; an explicit null or
non-array value leaves runtime skills unknown. Preview notices stay separate from
source groups because Core does not identify the source of each notice.
The team’s read-only Runtime shelf merges by origin, CLI and name and
deduplicates notices. Only the agent card shows `suppressed` for the next
start. `true` means suppressed and `false` means will load. A null value or
an unrecognized origin leaves the state unknown. Runtime entries have no file
path, reader target or artifact identity.

The policies themselves are the provider's
catalog, `GET /api/policies`: every policy with its scope words (`all`,
`persistent`, `role:NAME`, `swarm`, `swarm-member`, `swarm-role:NAME`, any
other word a tag), each listed once in one `Category` with all its scopes on
its row: universal (`all` or `persistent` with anything, or several roles and
no tag), core roles (one role and no tag, with or without swarm scopes), swarms
(only swarm scopes), coding and domains (a tag, without `all` or
`persistent`), and apart when
it has none; within a section by the first layer that gives it. A base brief
with no words of its own (`Source::bare`) is not listed. The amendments
are listed after the catalog is bound, on a read of their own (`GET
/api/amendments`, at most 4096 rows, refused as they are decoded past that):
each is a source of kind `amendment` scoped `runtime:NAME` or `model:NAME` and
keyed `{amendment:NAME}`, and a row not given to exactly one runtime or model
is left out as a malformed row is. Only a refused binding or a cancellation
there discards the library; any other failure, a duplicate name or a key
another source already has leaves the policies listed and says why. An
amendment's text is read only when it is opened (`GET /api/amendments/{name}`,
asked only for a name of at most 64 characters a path holds as it is), off the
UI thread and dropped if the reader has moved on. The briefs
supply only the base brief, told by each source's `kind`: the rest of each
brief is let go as it is read, and a brief that cannot be read, even every
one, leaves the catalog listed with the base brief shown once one can be; the
base and setup texts kept stay within the view's limits. For sources without
files, keys are `NAME` for policies, `{NAME}` for base and setup briefs,
`{amendment:NAME}` for amendments and `{other:NAME}` for unknown kinds.
Policy names cannot contain braces, so these keys stay distinct. A base or setup
brief is a frame: `Source::frame` splits it at the service's `{shared_policy}`
placeholder (policies follow a frame without one), and the reader draws the
frame's own words with that place marked instead of the placeholder. An agent's own
Policies section groups its sources by `kind` and by the widest scope that
gives each, with the sizes the service reports; a source of a kind this version
does not know is listed apart with its scope words as written. Policy metadata shares immutable
allocations between groups. Expanded skill and policy groups are limited to 4,096
rows and 16 MiB of display work; policy sources are bounded while decoding for
both team and agent views, and a brief past that limit ends the read. Excessive responses leave the last view stale. They poll
every 30 seconds, as do an agent view's Skills and Policies sections. An agent
view reads only the part its shown section needs.
Activity (`roster::views::activity`) shows when agents worked over the last
hour, today or seven days, from `/api/agents/states`, the states Agent
Interface Core observed. Today is not the local day: it starts with the first
work after the last four hours in which no standing agent worked, reaches
back over that pause while the start is less than three hours ago, and is a
day at most, so its read covers the last 24 hours and the view
(`views::activity::timeline`) finds the start in what was read. A read begins
six hours before the span, so a state that began within those six hours is
drawn from the span's start. Core records a state only when it changes, so an
agent that has worked or waited for longer has none there: the newest
observation of each such agent is read by itself, once what they ran is read,
except of an agent of a swarm begun in the span, whose line starts with it.
A whole read follows the
`before_id` cursor for up to 4, 16 or 96 pages of 500 by span, says so when
that limit leaves the oldest observations unread, and stops when the view
closes. The next read of the same span keeps a complete history and asks only
for the states after its newest, reading whole again when those fill more
than four pages. A longer span is drawn once its read lands and a shorter one
at once, from what is held. What the agents ran comes from `/api/agents`,
`/api/swarms`, `/api/reviews`, `/api/command-runs` and each browser's
`/api/browsers/{id}/sessions`, the paged lists followed back for at most
three pages; a Core that does not serve command runs or browsers has none.
A review stands in the row of the registration that asked for it, whatever
either is called now; the other three name their agent by name alone.
Core keeps a swarm's members only while it runs: until then the strip under
an agent's line is when those members worked, and after it the swarm's whole
run. Each part fails by itself: the view draws the rest and says what could
not be read in a foot it has only then. It reads every ten seconds while
shown. `timeline` holds the view's rules apart from its drawing: which agents
have a row and in what order, which stretches join at the scale shown, where
today starts, what folds and what the clock says.
`model_name` turns a model's id into the name people use, such as
`claude-opus-5-6` into Opus 5.6, and leaves an id it does not know as it is.
Quick views (`quick.rs`) are Decisions, Responses, Notes, Plans, Activity,
Interactions, Reviews, Usage, Team, Access, Skills and Policies, opened from the status
row as one panel lifted over the panes; apart from Notes, these views open
nowhere else (`Layout::show_view` refuses them in a pane). Which of
them the row shows, in what order, which groups are folded, and whether it shows
the presence is `[status_row]` in `settings.toml` (`order`, `off` and `fold`);
a view the file does not name shows after those it does, so a new
view appears without a migration. `Quick::offered` says whether the shown
workspace's connection can back a view at all, for the row, for opening it and
for keeping it open: Reviews needs a service that lists `review_runs_v1`. Each but Notes (below) is an
ordinary `ViewPane` bound to the shown workspace's profile with `quick` set;
it is never saved in the layout. Opened views are kept per profile connection, so reopening one keeps its place.
When the shown workspace's profile changes, views without unfinished work are
dropped, while non-Access views holding unfinished user work (unsent Decisions
answers or unconfirmed retry batches, policy edits, unsent conversation drafts, unconfirmed
sends/redeliveries, pane-local messages, agent actions awaiting an answer
in Team or Plans, or their remaining notices) are parked hidden in
`QuickViews::parked` keyed by their `ConnectionKey` so returning to that
workspace restores them cleanly; parked entries are pruned once their unfinished
work clears or their connection is no longer bound to any workspace. Access is
dropped whenever it is hidden, so its browser stream ends. The panel is not modal:
its layer takes no presses, so the panes and sidebar beside it stay usable,
and it stays open across workspace and tab changes until its own close, its
status-row item or Escape closes it, or the profile changes. Switched off in
Settings, it closes if it was in the row when it opened (`QuickViews::listed`);
one a link or decision opened while switched off stays. A link chosen in it
opens an answer in Responses and a plan node in Plans, each a quick view, and
a document or sheet in a pane (the selected one when empty, else a new one
beside it); Decide always opens Decisions. It has the keys (`QuickViews::keyed`) when it
opens or is pressed, and lets them go, staying open, to a press beside it
(a window capture listener outside the panel's drawn bounds and the status
row), to a control under or beside it that takes them, or to a command,
the menu's key bindings included (Close closes only the view while it has
the keys, as it does Settings). While it has them the panel tracks its own
focus handle, so only a field in it keeps them, and what had the keys when
it took them gets them back on close (`focus_before_overlay`, shared with
Settings). A native document page under the panel, under Settings, or under an open
document bar menu (**Versions**, **Headings**, **More**, or **Share**) is not
hidden: the overlying rectangle (when more than one is open, the one rectangle
spanning them, which can hide page between them) is cut out of it
(`Placing::cut` united with the menu's prepainted rectangle in
`Placing::apply_hole`, through the patched Wry's `set_hole`: a layer mask and
a `hitTest:` override on macOS, an X11 bounding and input shape on Linux), so
the rest of the page stays live and the panel or menu shows and takes the
pointer where it lies over the page. A tooltip is cut out of the pages it
reaches in the frame that draws it: every tooltip's card is made with
`components::over_pages`, which notes where it lies as GPUI lays it out, and
the window hands that to its pages (`Placing::cut_tip`) as it paints. Opening
a bar menu releases the page's focus (`Placing::release_focus`) so Escape and
reader keys stay with the menu, and a press on the visible page
(`ViewEvent::Focus`) closes any open bar menu.
In a document pane narrower than `conversation_width + conversation_page_min`,
an open conversation covers the pane on `surface` without a resize handle and
uses the same per-frame cutout (`Room::chat` united with `Room::menu` in
`artifact_web::canvas`) so the page keeps its bounds underneath.
On an X server without XFixes 2 or input shapes (Shape 1.1), or one that
refuses the shape, `set_hole` fails and the page is hidden while the panel or
menu lies over it, as before pages were cut (`Placing::uncut`). The
panel's bounds are measured as it paints, so a move or a first open draws
once more on the next frame to cut the page where the panel now is. A
menu of the quick view (Access's role and superior choices, the filters of
Interactions opened in Decisions) is deferred and
can reach past the panel, so pages are hidden while one is open
(`ViewPane::menu_open`), as for any other popover, and a press while one
is open stays the view's. A full-window image opened in the quick view
hides them too, as one opened in a pane does, and so does a note held in
a drag, which is drawn over everything it passes. A
press on a page beside Settings reaches only the page, which reports it
(`ViewEvent::Focus`); a report is acted on only while that page is shown
(not hidden nor parked) in a shown window. Not only in the active window:
on X11 the pressed page takes the X focus, and GPUI then counts its window
inactive. Kept open, Settings takes the native keyboard back only in the
active window, so a report from a page in a window not in use never takes
another window's keyboard. It closes Settings as a press beside it does, but
never drops unsaved theme edits (a page's script can send the same report),
and it takes the keys from a quick view. Settings takes the native keyboard
back from the page as it opens (`focus_native`), and as it asks about those edits,
whatever wanted it closed, and as it is left (`release_native`). The last two
happen by themselves too, once a setup is done: the window does not come forward
for them. Every press the window hears takes it back as well, since one in a page
reaches the page alone; it is heard on the window, as Settings and a quick view
keep presses from the elements under them.
The panel is drawn in the lifted colours: a `Lifted` element sets a
thread-local palette while the view inside it lays out, prepaints and paints,
so `design::colors()` returns it to every view and component there without
their knowing. In a dark theme it is the window colour a step toward the text
(the design's `#2f3035`), with darker wells and lighter rows laid over it; a
light theme keeps its colours. A press in the panel's header moves it and its
edges and corners size it, kept inside the space above the status row; the
views share one size and place, while Notes and Activity each have their own
(`Quick::panel`), held for the session only.
While the window is visible, the status row reads open decisions and recent
responses every 30 seconds for the items shown and refreshes them when a
quick view closes. Decisions adds pending machine joins, site sign-ins and
command requests from separate sources. Responses counts unread answers on
the newest page only. Usage draws a dot for accounts needing attention.
Notes (`notes.rs`) is the one quick view that is not a `ViewPane`: each
window keeps one `NotesPad` in the same lifted panel (opening at most 780 by 520, then sized by its edges),
opened with or without a profile and kept open when the shown workspace's
profile changes. Every window's pad edits one process-wide book of notes,
kept in `notes.json` beside `settings.toml` (no `layouts.db` change), the
note edited last first. A note's images are files in `notes-images/` beside
it, named `<note>-<n>-<nanos>.<ext>`, read and converted by Doc Chat's image
reader (`views::load_image`, the same limits and formats) on the background
executor, at most 10 a paste or drop and one paste or drop at a time. The
note lists them (`images`, left out of the file when empty) and its text
holds `[Image #n]` where each stands, `n` past every image and name the note
already has and every number still being read for it in any window (a
process-wide list). The name goes in at the caret the moment the image is
pasted, apart from a word before it, so typing meanwhile never moves it; one
that can't be kept is taken out again and the pad says why, and when none of
a paste was kept the text it replaced comes back. The result is applied to
the book even when the pasting window has closed. While a note's images are
being read it is not dragged anywhere (an agent drop says why), and a note
deleted meanwhile finds them by their file names on Undo. An open note draws
at most 24 thumbnails. A file named in `notes.json` is used only as a
plain name in that folder. On load, an image whose name left the text is
dropped from the list, and a name with no entry, as an older app saving the
file leaves, is matched again to its file by the note and number in the
file's name (the newest of that number). Then, on a thread of its own and
only when notes were read, the app's image files that no note holds, that no
`notes.json.*` copy kept aside names (a copy that can't be read stops the
sweep), and that are over a day old are removed, so another copy of the app or a deleted note's Undo still finds
recent ones. Dragged into a terminal or onto an agent, each name becomes its
file's quoted path; into a Doc Chat that takes images and has room for all
of them (4 a message), the text keeps the names and the files are attached
in their order, and anywhere else the paths are pasted as for a terminal.
Edits are written about 400 ms after typing pauses,
on the background executor, and at once when the app quits, owner-only; a
failed write is tried again at the next, and the pad says why it failed
until one succeeds. Each write holds an advisory lock on `notes.lock`
(owner-only) beside it, so two app processes check and write in turn; one
that can't take it within 2 seconds is not written and is tried again like a
failed write. The file's modification time, length and inode are remembered
at each write and just before the read at launch, and a
file changed since by another process is hard-linked (copied on a disk
without links) as `notes.json.replaced-<seconds>[-<n>]` (a new name, never
over an earlier copy, and once per version of that file however often the
write is retried) before this one writes, so neither loses what it saved and
a failed write leaves `notes.json` whole. A `notes.json` that can't be
read is read again holding the lock (tried once, as it is read on the UI
thread; without it the file is left alone and never written over), then
renamed to an unused `notes.json.unreadable-<seconds>-<pid>[-<n>]`
(the process ID, so two copies of the app never pick one name), and one
that can't be moved either is never written over. A changed note tells every window's pad through
a GPUI global naming the pad that changed it; every other pad reloads the open
note's fields, so a pad in a window not in front never types stale text back
over a note. A note dragged from the list (a `NoteDrag`) onto an agent
row in the Agents section is sent by `roster::feedback::tell` as
`POST /api/messages` from `agent-interface-app` to that agent of the shown
workspace's profile, the route feedback on a record already uses, so no
Agent Interface Core contract changes. An accepted message marks the note sent to that
agent, even when its window has closed; a refused or uncertain one is said
under the list until the pad says something else, and the note is left as it
was. Only the dragging window's agent rows take a note, and only where the
Agents list shows them, sent through the connection the row was drawn with,
so a workspace switched during the drag can't carry it to another profile's
agent. Notes with image markers backed by saved files expand to local paths.
The terminal accepts them only on its local file route. The Agents list
requires the same connection and a fresh roster showing a registered,
unsandboxed agent on this installation. Both refuse the whole note otherwise.
An upload belongs to a single launch and could expire before a queued
message arrives. Document drafts handle attachments separately.

A note let go on a terminal pane is put at the prompt of the pane
under it (`TerminalView::place_at_pointer`, as `Input::Place`: like a paste,
but text with a line ending is refused unless the program has bracketed
paste on, so no line runs before the user sends it). File drops use
`drop_files` and `receive_paths` to route the files before pasting.
A note dropped on a conversation goes into its draft at the caret.
Neither note drop submits the text. Both report the note over them to the window, so its copy says
it will be pasted, except where the lifted panel hides them. A terminal
reports it only if the note would go to its session (`takes_note`): not while
typed input is held back for the session's own screen, nor one with images
where the file route is not local. Whether a note of several lines is refused
is known only to the session, once it is let go.
A saved view records the agent section it opens on (`view_section`); a pane
saved by an earlier version as one agent's policies opens on that agent's
Policies section and is written in the new form with the next change. A
saved section the Agent view no longer has (`permissions`) opens on the
Overview. A saved pane of the retired local Artifacts or Tags view, or of a
view that no longer opens in a pane (`View::opens_in_pane` allows only an
Agent card, Connections, and a Workspace view on `documents` or `sheets`; Team,
Usage, Activity, Skills, Policies, Access and the other Workspace feeds are
quick views of the status row alone), opens as an empty pane offering the
chooser, with no schema version change. A Workspace pane records the feed it
shows (`view_feed`: `documents` or `sheets`) and reopens on it; `set_feeds`
writes no other feed. A window saves each switch made
in it, and only those, so a switch in another window is kept. A switch stays
unsaved until a save holding it lands: one made while another save runs, or
whose save met another window's edit, is saved after the next save lands, and
Discard drops it. Neither a saved feed nor a
feed refreshed from another window moves the keyboard. Pane
identity ignores the feed, so a pending save never rebuilds the pane. A
Workspace pane saved with a feed this version does not know, or none, opens as
an empty pane rather than failing; a feed on another kind of view is ignored,
and earlier versions ignore the key.

Waiting on You also hosts command requests. `roster::profiles::commands`
uses the verified profile connection for all reads and writes. Core prepares
the executable paths, scope boundaries and warnings, authorizes decisions,
runs commands on the target machine and owns the run records. An unreadable
command invalidates the entire request so approval indices never shift.
Other list items remain visible. A Core without these routes has empty lists.

`desktop::command_requests` shares one source per connection across the
queue, status count, workspace dot and Access. Its separate stream keeps
older services' browser subscriptions independent of command event support.
`command.request.changed` invalidates the open list and `command.run.changed`
invalidates the named agent's runs. Reconnection refreshes both. The source
checks a click against the displayed request, locks that request across
windows during submission and discards reads begun before an answer settled.
An uncertain approval or denial triggers reads only, first of open requests
and then, if the request is no longer pending, of the agent's newest runs,
matched by request ID.
A refusal keeps the request on its card with Core's message, whether it
carries a known `Reason` (such as `GithubTarget`, where repository access
applies) or only a code, as `command_executable_changed` does.

`CommandSet` and `ToolFamily` come only from approval. The access adapter
excludes them from direct grant and bulk writes while retaining revocation
by ID. `views/access/commands.rs` binds a history entity to the selected
registration while **Approved commands** is open. Older pages use Core's
`next_before` cursor. Invalidation rereads visible pages because even an older
run can still be running. Stop uses the run ID. Core accepts it with an empty
`202`, so the row says the stop was requested until a read shows the run ended.
Each unresolved stop keeps its own note by run ID, also while the run's state is
unknown, as when its machine is offline.

Waiting on You reads Agent Interface Core's Decisions routes (`views/decisions.rs`
in the roster crate, `desktop/views/decisions.rs` in the app):
`GET /api/decisions` for the open queue, whole, and
`GET /api/decisions?state=closed` for the history, a page at a time on the
service's opaque `older` cursor. Every set the contract may grow decodes an
unknown value to its stated reading (an unknown state is closed, an unknown
block kind is drawn as one this version cannot show, and an unknown link kind
shows its title and opens nothing), so a newer service never makes the queue
unreadable. A decision's details and an answer's blocks are read one by one: a
known kind in a broken form is drawn as one this version cannot show, and costs
neither the other blocks nor the record. The bytes of a picture in a decision
(`views/decisions/pictures.rs` in the roster crate) come from the Document's own
media route at the revision the block names, or from the still of the version of a
Video it names, with that still's digest as `If-Match`. At most 32 MiB are
read; a block that says more is refused before anything is sent. A 404, a 412
and a 409 that says `changed` mean the picture is gone; anything else, as a
machine that is offline or a refused profile binding, may pass and can be
tried again. The app reads and decodes the pictures of the decisions that are open
(`desktop/views/decisions/pictures.rs`), at most two at once and each on a thread
of its own, before the pane is drawn, for the size its frame has at the window's
scale; drawing only looks them up. They are held by where they lie, which names bytes
that never change, so a poll of the queue reads none again. A Video's still goes
the same way; its room takes the shape the block gives the Video, an image's
room follows the width of the text, and neither waits for the picture. A card folded, its
context hidden, another section or the pane leaving the layout stops the reads and
lets go of the pixels, on the graphics card too. The large view is read anew at
its own size, is drawn by the conversation's viewer, and closes when the keys go
elsewhere or its picture is no longer among those open, so native pages, hidden
while it is open, never stay hidden behind nothing. A document link reads only the document's metadata history for
its newest revision and leaves the reader to read and check the HTML once; an
issue or pull request link opens on GitHub only when its repository is a
plain `owner/name`. Only the last link chosen opens, and only while Waiting
on You still shows the list it was chosen from. Answers go in one
`POST /api/decisions/answers` of at most 100 answers and 128 KiB, under a
request ID. A server error other than 503 or 507, a lost connection or an
unreadable reply leaves the outcome unknown: the submission is kept, its
answers locked, and sent again as it was under the same ID, so it is taken
once; any other refusal took nothing, though a retry refused leaves the
earlier submission unconfirmed. The receipt is applied to the queue at once:
a closed decision leaves it, and a refusal's decision, as it stands,
replaces its card. Each answer names the revision its card was drawn with,
so a wording read but not yet drawn holds it, and is judged on its own. Chosen options
and notes live in the pane until they are sent; a decision that leaves the
queue drops them, and one reworded since holds its answer until the person
takes it again. The queue and each receipt are read up to 32 MiB, since the
queue comes whole and the history reads 20 at a time. Both follow `decisions.changed`.
The protocol fixtures under
`crates/roster/src/views/fixtures` are Agent Interface Core's, copied to test the
decoding against.

Answers come from Core's read-only `/api/responses` feed. The app reads no
progress reports: Agent Interface Core no longer keeps them, nor conversations about a
report or a plan. Older Interactions records may still link to them (relation
`from_report`, a record target of kind `report`, or a conversation target
naming `report` or `plan`); such a link, like any link in a message that
opens nothing, shows as a plain label rather than a control, its relation read
as "From a progress report". A record target of kind
`report` whose own kind is `response` still opens that answer. Waiting on You
is a section of the Reports view, not a feed (`ReportQuery::Waiting`): the
Decisions quick view opens on it, and it reads the Decisions routes while shown, pausing (`set_active(false)`)
like the other record feeds while Plans, Sheets or Interactions is shown over
it and reading at once when you return to it. Pagination follows each feed's cursor; Refresh starts
at the newest page. An optional agent filter is sent to the feed and retained
across view changes and pagination; choosing another agent restarts at the
newest page. The picker reads configured agents, with page authors as a
fallback when the roster is unavailable. A home move pauses both reads,
preserving the last filter choices and matched CLI badges. An open record keeps its contents
through background refreshes. A Response open in the record reader, as from a
link, is polled by ID so its correction metadata stays current even after newer
publications move it off its former list page.

Responses are an inbox (`desktop/views/inbox.rs`): the list and the open
response side by side, read as up to ten pages of 50 from `/api/responses`
(each page capped at 32 MiB, which 50 of the longest answers fit), so the
list holds the newest 500 answers and **Older responses** reads on from
`before_id`. If a later page is refused, too large or too slow, the rows
already read stay visible and the list retries in three seconds. Fallback polling
checks only the newest answer first. While it is the one the
last full read began with, that read is kept, since every answer and every
correction is a new newest answer. The pane's polling worker keeps that
read for its current request, and reads whole at least once a minute, on
**Refresh** (shown only while nothing could be read), and after a read a
later page cut short. A response is its correction
chain, listed once at the answer no correction supersedes and keyed by its
`conversation_id`, the chain's first answer (the answer itself when it names
none), with the time that answer was
published: the service has begun its numbering again within one profile, so
the number alone could give a new response an old one's pin. A correction
takes that time from the first answer among the answers read, or else from
one read of that answer alone (16 such reads at most per read of the list;
an answer the service refuses ends only its own read, one it does not answer
ends them all);
where it cannot be read, the chain the pane last read that answer to belong
to is kept (up to 4,096 answers), and an answer never named so is keyed by
the number alone, which holds no pin or archive: its reader offers neither
until a read names the chain. Read state is the shared
per-revision seen store, so a correction reads as unread; pins and the
archive are app-local sets of those keys alone. Unlike Documents', which
keep each pinned or archived document's metadata, they list only chains among
the answers read: a pinned or archived answer older than the newest 500 shows
after **Older responses**. The search folds each answer's text to lower case
once, by ID, since authored text never changes.
A page of responses decodes up to that 32 MiB, past the 4 MiB other feeds
stop at, since each answer comes as text and as blocks. Text blocks
(`blocks`) are drawn through the Markdown renderer's block types as plain
text, selectable, the leading `lead` block a step larger. A plain answer,
which the service serves as one paragraph of its own text, or an answer
without blocks from an older service, draws its Markdown, as answers always
have. A correction an older page names opens by its number in the record
reader, whatever page or search holds it. `part_of` is shown by its
title, and opens that plan node in Plans. The open
response is the one chosen while its tab and search list it; one a refresh
no longer brings, as when a correction moves it off an older page, stays as
it was opened. A view narrower than the list and the reader's minimum shows
one at a time. A Response opened by a link from Waiting on You opens in the
Responses quick view's record reader and draws its blocks the same way.

A Document's reader and a Sheet place one native conversation
(`views/conversation.rs`) beside the authored content; no other reader has
one (the reader creates it only for `ReportContent::Document`): a card lifted over the reader's right side with a
thread and a message box while open, and a **Chat** button at the end of the
reader's toolbar that opens and closes it, counting new replies while closed.
No authored HTML can reach it. It retains its thread and draft by provider,
author and record identity while its saved pane exists, including hidden tabs.
Hidden readers pause polling. One the layout hides, as on switching tabs, keeps
an open Document's web surface hidden; a minimised or covered window keeps it
showing. Delivery workers
can still finish and retain their result. On explicit send,
`roster::feedback` fetches the Response by ID or reads only revision metadata
for a Document and verifies the exact revision ID. It checks the original
stable author ID and current registered name, then uses the existing
authenticated `/api/messages` POST as `agent-interface-app`. The message carries
the record kind and ID plus the user's text, not the original content. This is
ordinary feedback, without signed owner-confirmation provenance. The existing
name-based API cannot make source lookup and recipient routing atomic. Each
message is sent once; a refused message can be retried, and an unknown delivery
is marked without automatic resubmission. That is the path for a record
Agent Interface Core keeps no conversation for.

Otherwise `roster::conversations` reads and writes the record's conversation (`/api/conversations/{kind}/{id}`). A record names its
conversation: a document by its stable document ID, an answer by the root of
its correction chain. Requests go only to the provider the record was
read from; after a connection change they are refused until it is reopened.
Only the conversation shown in a visible pane is read. Agent Interface Core
announces changes to conversations on its push stream
(`conversations.changed`, listed as `conversations_changed_v1`), which one
follower for each connection keeps open while any window holds a conversation of
it: one announced for the conversation shown is read at once, as is any shown
when the stream opens or lost events. The app also polls, every 5 seconds while
open and every 25 while closed, and every 25 in both while changes are sure to
be announced: the stream is open, the last read succeeded, no older message is
still pending or held, no read marker is still to be moved, and Core listed the
capability or, on a joined machine, which lists none, has announced a change
since the stream opened. Each read takes the newest page; entries that page
no longer holds stay with the older ones, which load on request, and older
owner messages still pending or held are re-read by ID with each poll. Until
Agent Interface Core first answers, a message waits in its own local entry
rather than choosing a path, and a retry always takes the path the message
first took. Each message carries a
client request ID in its `X-Agent-Interface-Request-ID` header, so a send whose
outcome is unknown is retried with the same ID and stored at most once. A
stored message whose delivery failed is redelivered without a new entry. Each
entry keeps its redelivery request ID while the outcome is unconfirmed.
A refused replay shows Core's reason and retains the ID because the
earlier attempt may have been queued. A refusal on the first attempt or a
request conflict lets the next click start a new request.
`conversation/thread.rs` keeps the thread as rows in a GPUI list, which lays out
and paints only those in sight, so a redraw costs about the same however many
messages are loaded. Each redraw lists every row again and tells the list which
came, went or may have changed height, which keeps the reader's place and the
heights already measured; a row not measured yet counts as a guessed height.
Every message's selectable text is counted in order whether or not it is drawn,
so a selection reaches, and copies, messages out of sight. Earlier messages load
above the one being read, which stays where it is.
Opening the panel reveals the newest messages; later arrivals follow only
while the reader stays at the bottom. A painted frame at the bottom advances
the owner's read marker through that frame's fetched entries. The "new" divider
stays at the marker from when the panel opened. Read acknowledgements retry at
most once per polling interval, including after failure. The service's `not_found`
for an artifact it has no record of switches the conversation to one-way feedback;
any other 404 shows as an error. A shared skill or policy has
no record, so its conversation finds its identity on the first read: the
current provider, then the `artifact_id` that `/api/skills` or `/api/policies`
lists for its source path. Without a maintainer, a message names the agent the
person chose.

A conversation about code (`roster::conversations::code`) belongs to a worktree. Core
is told of it, by its machine, Git directory, folder, branch and name, when somebody
first asks there (`PUT /api/code/worktrees`), and answers with the ID of its
conversation, always the same one. That the profile's Core keeps such conversations it
says by `code_conversations_v1`. A joined machine cannot say it, so there the list of
worktrees is asked for first, and a 404 means that it does not. A message names a file,
or lines of it with the commit they are counted in, and never has text of a file.
`conversation/code.rs` is the view's part. The worktree is registered when the panel
is first open, and again every 5 seconds until Core answers. Until then, and while the
worktree's folder is gone, nothing is sent, retried or redelivered (`is_held_back`), but
the message box takes and keeps text. The repository can list a worktree whose folder is
gone until it is read again, so `Repositories::is_worktree_gone` keeps what the last reads
of the worktree itself have found. The place is that of the next message only, and
comes back with one taken back to edit. An agent the person chose is kept by its ID and
gets the message though another is responsible by then; once it takes part no more, the
person chooses again. The choice lies in the draft, so after a restart it holds for text that
was not sent. The agents to choose from are shown while nobody is responsible, or once the
name in the header is pressed and as long as there is another one (`is_choosing`). Then
Escape puts them away first, wherever the keys are in the conversation, and the
conversation only with a second press, not while the key is held.

Once Git has a worktree no more, Core is told that as well
(`DELETE /api/code/worktrees/{id}`), for each one whose conversation the pane still has,
also if another is open by then (`Code::tell_of_removed`). That goes by the last read
of the repository. It waits while that failed or the folder of any worktree is away, as Git can
list that one under another path, and it leaves out the main worktree, which is not always
listed. Core is told once, and if it does not answer, again with the next read that brings
something new. What was said there can still be read. If the worktree comes back, it is
registered again before anything is sent, also where Core did not answer, as it can have
heard it. One that is removed while the app is closed, or once the pane has let its
conversation go, is not told.

`views/code/asking.rs` has the conversations of a pane, one for each worktree that
somebody asked about there, made by the first press of the key or the pill. Until then
nothing is registered or read. Only the open worktree's reads Core. `File::chosen` says
what is asked about, by the file on screen and not by the one still to come: its path,
the lines selected and the commit at `HEAD`, or for lines taken out the base commit and
the path the file had there. It is taken as somebody asks and does not follow the
selection. As the agent reads the disk, lines of a text with unsaved changes are only
offered. `Code::follow_place` takes them back once the file named is typed in, and names
those selected by then once it is saved. Text written before keeps its place where the
panel is opened without new lines. The body measures the room that the panel leaves,
which the files column goes by, and the bar goes by the pane. Nothing is typed into code
that the panel covers: `Code::focus_file`, through which every control gives the file the
keys, closes it, and in a pane that becomes too narrow for both the message box takes
them.

A click on what a sent message points at leads back there (`Code::go_to_place`), with the
keys left in the conversation unless that lies over the code. For lines taken out, whose
message has the path before the changes, the file that came from it is opened, and the
changes alone are shown if they still count from the same commit. `File::point_at` keeps
the place until the changes of the file are known, as no fold can open before: a text that
is there sooner is shown from the line on, and goes there once more with its marks, also
if the reader has scrolled meanwhile. An old line is gone to only in the base text it was
counted in, or in the current one if the file is as it was in that commit again. In any
other the file begins at its top. The `changed_files` of an agent's message lead there in
the same way, as places without lines. A file that such a place opens begins at its first
change, as after a step to the next file, and one that is open already stays where it is.

An open conversation is drawn with every frame of the code beside it. With 200 messages
in it, a frame after a letter typed in the code takes 1.93 ms, and 0.81 ms without it
(release build, the median of 200 frames on a GitHub runner). So it costs 1.1 ms, a tenth
over the 1 ms allowed for it. Holding it with `cached()` saves nothing: its pane is a
cached view itself, and GPUI draws all that is in one anew when it draws that one. A
thread that is cheaper to draw would help, beside documents and sheets as well.

`roster::conversations::Client` owns a verified connection and one artifact's
kind and ID; `roster::feedback::Client` owns a connection and the original
record. Both verify that the record belongs to the same profile and machine
before construction. Clones retain the original connection; reads,
pagination, read markers, sends and redelivery never resolve the current
selection. Callers retain the message's request ID, recipient and anchor when
retrying an uncertain conversation send. Images in a Document's conversation
go up first (`POST …/attachments`, the raw bytes with their type, each at most
10 MiB, 90 seconds per transfer), one at a time on the send's worker, and the
message then names their IDs; an image kept without its answer is one no
message names, which Agent Interface Core removes after a day. The view keeps each image's
ID once kept, so a retry names it instead of sending it again, and uploads it
again only when Agent Interface Core no longer knows it, under a new request ID; since
Agent Interface Core answers a repeated request ID as it first did, that refusal means
nothing was stored, even after an unknown outcome. Send waits while
images are read or an earlier message's images go up, and Retry while an
earlier message's images go up, so messages keep their order. That wait is
shared by every view of the same conversation, such as two panes on one
revision, through a count kept per conversation for the whole app. A stored message's images are read back (`GET …/attachments/{id}`)
one at a time while its panel is shown, those the person chose first, then the
newest. Only thumbnails are kept, of the thread's 48 newest images and up to
8 older ones chosen; others show a button that reads them. Thumbnails leave the
window's atlas once the thread no longer keeps them or the conversation is no
longer shown or its panel closes; the draft keeps its own. Read marks wait while a full view covers the window,
and while Settings or a quick view with the keys is open. A quick view worked beside covers only
where it lies: read marks wait while its panel, where it was last measured when the read is
decided (none yet covers all), overlaps the thread as last painted (a conversation in
that quick view itself is still read).
`conversation/images.rs` turns pasted or chosen files into PNG, JPEG, GIF or
WebP, converting other formats the `image` crate reads to PNG a few kilobytes at
a time, so one too large to send stops being encoded once it is, and decodes every
image itself, within dimension and memory limits, to one still frame of bounded
size, turned upright as its orientation says: GPUI never decodes an image from a
file or from Agent Interface Core. The full view is decoded when opened, read again from
Agent Interface Core if stored, one read at a time with only the latest choice waiting, and
released from the window's atlas when closed or when
focus moves elsewhere. While it covers the window, the desktop hides native
pages as it does for popovers. Feedback verifies the author and
submits on that same binding, with no automatic retry after an unknown result.
Binding refusals remain explicit. Native retained-content readers can use these adapters while keeping their
connection for the pane's lifetime. Deferred operations capture that pane's
client; they never look up the selected profile. The record's conversation
entity keeps its draft, pending sends and retry identities across hiding and
navigation. Bound read workers check origin and selection generation before
applying an update. Document revision navigation retains the same pane origin.

Bound seen-state and discussion keys include the profile and machine IDs,
so one profile's records are never marked seen by another's. The explicit
constructor supports Reports (Waiting on You, Responses, Plans, Documents,
Sheets, Interactions and Reviews), Usage, Activity, Skills, Policies, Team,
Connections, Access and registration-pinned Agent views (requiring matching
live-status ownership). Activity refreshes share the bound content worker, including generation checks, hidden-pane cancellation and
the original connection. Only name-only Agent cards and name-only terminal
navigation remain unavailable through this constructor.

Native bound Skills retain the rendered catalog row, stable artifact ID and
verified connection when opened. Preview reads select an immutable provider
revision and verify its digest; provider paths never become local file reads.
Closing or reopening uses a new completion ticket, so an obsolete response cannot
populate the next opening. The reader keeps its original metadata through catalog
refreshes. A skill has no conversation. Missing IDs and
repository/runtime-local previews show unavailable; they do not fall back to local
SKILL.md files.

The general read-only adapter in `roster::views::bound` captures the same
verified connection for Team, Activity, Skills and Policies. Its
closed request set excludes Agent inspection and local runtime or skill-file
reads. Optional history or per-agent enrichment cannot hide a connection
refusal; cancellation discards the complete observation. Native navigation and
actions are wired separately.

The app's `profiles::Client` discovery methods (`list`/`show`) invoke only the
provider's local `profiles list/show` commands using an explicit executable and
captured operator environment; other methods and controllers on that client
also invoke `agent-interface pro`, `agent-interface runtimes`, `agent-interface profiles create`,
and `agent-interface setup` under the same captured executable and environment. It
preserves managed-agent identity so the provider's operator boundary still
applies. Short-lived commands through `Client::output` (`profiles
list/show`, `agent-interface pro` and `agent-interface runtimes`) use a nonblocking pipe to
bound retained output and supply backpressure, with bounded duration and
cancellation, and own a process group cleaned before reaping its leader so
wrappers cannot leave background writers behind. `profiles create` and `setup`
instead read bounded output from an anonymous regular file and use direct-child
cleanup (`Invocation`), intentionally leaving provider service descendants
alone. Nonzero exits stay errors, and `show` must return the requested profile
ID. Discovery does not connect, start or repair a provider. Returned records
require the normal authenticated handshake before content use.

`roster::profiles::operations` prepares an immutable request to create a
profile and records what became of it: the profile the service made, or a
bounded refusal code. The first result is kept and cannot change. Provider
error prose is dropped. These models execute no command and grant no content
authority: a made profile still needs the authenticated identity handshake.
Bound first-agent setup remains a separate contract.

Durable Documents use Core's metadata-only `/api/documents` list and exact
`/api/documents/{revision_id}` JSON reads. Agent Interface Core owns immutable revisions,
stable document and author identities, publication authorization and retention;
Interface owns native selection, filtering and rendering. The list is latest
per document, not per author. The list filters by agent itself, over its whole
read; **More from** asks Agent Interface Core for one stable author's documents instead,
until **All agents** returns to everyone's. The reader keeps the selected revision until an explicit navigation;
checking for a correction does not replace its contents. Document lists follow
`documents.changed` as Responses follows `responses.changed`. A body is
read on an explicit request, on reveal if a
prior read has not yet satisfied that revision, or on reveal of a parked older
openable revision when a newer head exists (`NeedsExactValidation`) so its
continued availability is verified via the exact revision endpoint.
While a Document is open and its pane visible, the reader reads
`/api/documents/{document_id}/revisions?limit=1` every three seconds, metadata
without HTML; it offers any newer revision it finds, refreshes mutable
`author_name` and `agent_name` when the head matches the open revision, and
surfaces missing-document (404) and binding-refusal banners even on periodic
polls.

Read marks (`desktop::views::seen`) keep opened records beside settings with no
entry cap, combining the `seen.json` entries of older versions with
owner-only (`0600`) append-only newline-delimited JSON deltas in `seen.log`. A
mark that stands in `seen.json` is never copied to `seen.log`, so both are read.
Newly opened keys are deduplicated in memory and appended in batches on a
background writer (prefixed with a newline so any torn prior final line stays
isolated and ignored on load, and requeued for the next mark if an append fails)
without rewriting `seen.json` or the full set per read. On quit,
`desktop::views::seen::finish_saves` kicks any idle queued marks once and waits
up to two seconds (the same unmeasured bound `settings::finish_saves` uses) for
the background writer to finish.

Pins (`desktop::views::pins`) live in `pins.json` beside `seen.log`, keyed by
profile and by a document's `document_id`, a workbook's sheet ID, or a
response's first answer (its number and publish time); they change
nothing in Agent Interface Core. A pinned document keeps its newest revision's metadata as
last read. After each read of the list's first page, each pinned document not on
it is checked through the same metadata-only history, which brings the kept
revision, time and author names up to date without reading HTML. The history
lists no title or size, so those stay as last read until the document is on a
page read or opened; a size too large to open is not carried to a newer
revision, whose own is checked when it is read. A document Agent Interface Core answers
404 for loses its pin. The Documents list reads up to five pages of 100
documents on each read, so search, agent chips and sorting work on the whole
set rather than one page. **Older documents** reads the next five pages from
where the list ended, and **Newer documents** goes back. A page after a cursor
that lists a revision not older than the cursor is refused, so no document is
listed twice.

Pictures (`desktop::views::pictures`) are what a pinned document's card
shows: one PNG of the top of the page per document, in `pictures/` beside
`pins.json`, listed in `pictures.json` by profile and `document_id` with the
`content_sha256` of the revision pictured and the page's main colours then
(`reading::page_colours`). A card shows it only while a page has those colours,
so none stands in another theme; one listed without colours, as before 0.5.6,
shows in any. The reader's web view reports when
its page has loaded (`artifact_web::Notice::Loaded`, from Wry's page-load
handler); 700 ms later, so the page's own scripts have drawn, the reader asks
the page how far it is scrolled and, only while it is at its top, the view
for a snapshot of its top (`Surface::picture`: WebKit's
`takeSnapshotWithConfiguration` on macOS, `webkit_web_view_get_snapshot`
scaled through Cairo on Linux), 600 points wide and 0.6 times as high. A view
that is hidden or covered then is tried twice more; a page already scrolled
keeps the picture it has. The file is written off the main thread, for the
person only (folder `0700`, file `0600`), then the list, at once; only once
the list is written is the folder swept against it, so a replaced picture,
one past the cap of 64 or one left by an interrupted write is removed, and a
list that could not be written still names files that are there. Past the
cap the oldest picture goes, any unpinned document's before a pinned one's,
the new one among them: a document that is not pinned puts out no pinned
one's picture. None larger than 4 MiB is kept. A picture is a copy of what was on screen: it
is never sent to Agent Interface Core, and a card whose document has a newer revision
keeps it with a note saying so. The list reads a file name from the list only
when it is a plain picture name, so an edited list cannot point elsewhere.

The agents the person went to last (`desktop::recent_agents`) live in
`recent-agents.json` beside `pins.json`: at most 64 pairs of profile ID and
agent name, newest last, written through the same atomic background writer as
`pins.json`.
Choosing an agent or swarm member in a new pane and going to an agent from the
panel, its menu or Jump each move it to the end. The new pane's first screen
reads it to pick which three quiet agents it lists; nothing reads it otherwise.

Archives (`desktop::views::archive`) live in `archive.json` beside `pins.json`,
keyed the same way, with sets for documents, workbooks and responses, plus kept
metadata for archived documents. An archived
document's metadata is kept with it, so one older than the documents the list
reads is still listed under Archived and can be restored. Archiving is
only ever the person's act, never age; it changes nothing in Agent Interface Core and
leaves the pin as it was, so a restored item returns where it was. The shared
list model (`desktop::views::listing`) filters and sorts entries from both
lists the same way: pinned items take part in the search, the shelf and the
writer, and show as cards only on every item with nothing searched; writers
come from every item not archived, and the archived shelf shows no cards.
Each entry carries its author's one-line text, a document revision's `summary`
or a workbook's `description`, with its whitespace collapsed; both are
optional, absent from an older service, and kept with a pinned or archived
document's metadata as last read. A row shows it after the title; a card
shows it in the tip on its time, after the exact time and the detail (a
document's correction, a workbook's rows and tabs), and a document's card with
no picture of its page shows it, else the title, in the picture's place. The
search matches it.
An open HTML reader remains uncached so native child creation is replayed when
overlays close; native record lists retain their usual rendering cache.

On the single-JSON route (used only for peer-shared revisions, where `origin`
is present), exact-document
reads allow a response of `6 × 32 MiB + 8192` bytes, covering JSON escaping of
the bounded 32 MiB UTF-8 HTML, and the native adapter validates the decoded
body size, metadata envelope, revision ID, byte count and SHA-256 before passing
HTML to the same isolated system-webview surface. Reading a document on that
route and publishing one wait up to 95 seconds, since on a joined machine Agent
Interface Core may take up to 90 seconds to carry a large one from the home;
the list waits the usual 15. A listed peer share larger than `DOCUMENT_HTML_LIMIT`
stays in the list, so a limit Agent Interface Core raises later never hides the
rest of a page; it is not read, and the reader says to update the app. A
peer-shared revision learned to be too large only by reading it, such as a
pinned document's newer revision, keeps its metadata, checked as strictly as an
openable one's, and drops only its HTML: the reader shows its size and revision
links, its pin keeps the size, and opening it again reads no HTML. A missing
list is an error, distinct from an empty catalog.

Local Documents (`origin` absent) always use the streamed route, with no 32 MiB
HTML limit or 56 MiB embedded-asset limit. Before opening a streamed
download, the manifest pages (up to 200 entries and a 32 MiB per-page memory
guard) must agree on the fixed revision fields, names must be unique within
media and within assets, and the asset count and total must match. HTML and
each declared asset are checked for status, no content encoding,
`Content-Length`, and quoted `ETag` before reading the body, then counted and
SHA-256 hashed as bytes arrive (with incremental UTF-8 validation for HTML),
and asset references are resolved against the declared list. Any mismatch,
refusal, cancellation, or pane close stops the read and drops the file without
opening the revision.

Staged HTML followed by raw assets lives in an unnamed private temporary file
created via `tempfile::tempfile_in` inside a `0700` `document-staging`
directory beside the app's settings file (never the system default temporary
directory, which is often memory-backed on Linux). Because it is unlinked at
creation, it has no name or path to leak and the OS reclaims it on every exit,
crashes included.

Initial loads and app-initiated rebuilds (such as after a web process crash)
assemble `PageSource` off the UI thread—embedding verified assets with no time
limit, inserting figure markers, and replacing declared media references—so the
synchronous custom protocol handler serves pre-built bytes. A declared media
reference shows its name and size, and why it isn't available; the app doesn't
play it. Remaining full-page copies are known costs, not new limits: the figure
scan's own temporary HTML copy (and the media scan's own when declared media
references are present, each dropped before the next stage), one complete reply
body for `wry`, and WebKit's own renderer memory. Only a reload started by the
page itself (`location.reload()`) rebuilds from the staged file on the UI
thread.

A Document carries no code of its own. To show a change or a passage of code
it holds a pointer to Git: `<figure data-agent-interface-diff="1" data-repo="owner/name"
data-base="…" data-head="…" data-paths='["src/a.rs"]'>` for `git diff BASE HEAD`
of two commits' trees (`data-paths` optional), or `<figure data-agent-interface-code="1"
data-repo="owner/name" data-commit="…" data-path="src/a.rs" data-lines="40-58">`
for a file's lines (`data-lines` optional), with full 40-digit commit IDs and
an optional `figcaption`. A published video is named the same way, by its ID:
`<figure data-agent-interface-video="1" data-video="…">`.
Before the reader serves a verified revision,
`app::code_figures::prepare` scans the page off the UI thread within an 8-second
scan deadline (unmeasured guard). On timeout the page is served as stored. Pages
with no eligible figures bypass lazy setup with no extra figure scripts and zero
polling. Pages with eligible figures receive inert random per-page marker
attributes (`data-ai-f-<uuid>`) on each prevalidated `<figure>` and `<pre>`
start tag, paired with a page-local Rust table of pointers and decoded JSON
blocks with no per-page count cap and no page-wide aggregate view byte cap.
Leaving the reader, switching revisions, or closing cancels scanning and any
active figure worker immediately. Refresh discards the page's lazy state and
re-scans from scratch so newly fetched commits appear with no stale unresolved
cache. A Document kept from a peer's share skips Git pointers completely and is
given no folders, so no local checkout is read for it. A video
it names gets a card that says it stayed with the peer, and nothing is asked
for it. Its tagged JSON blocks
still render lazily through the host script while peer authored scripts stay
disabled (`script-src 'none'`).

- **Finding pointers.** A `memchr`-based ASCII case-insensitive precheck first
  looks for `data-agent-interface-code`, `data-agent-interface-diff`,
  `data-agent-interface-video` or
  `data-agent-interface-json` so ordinary Documents (including image `<figure>`s)
  bypass `html5ever`. When a marker is present, the `html5ever` tokenizer reads
  the page as a browser does, so markup in comments, attribute values, scripts,
  styles, text areas, titles, `noscript`, SVG and MathML is not a pointer.
  Outside oversized start tags, `memchr` scans to each `>` so every tag ends at
  an exact byte offset while deadline checks are batched every 64 KiB and
  oversized start tags keep their 1 KiB duplicate-attribute guard. Every byte
  outside the inserted inert start-tag marker attributes stays as stored. A
  figure with another version, a short or non-hexadecimal commit, a path that
  is absolute or has `..`, empty parts, backslashes or control characters,
  unreadable JSON, a repeated attribute, or content other than whitespace,
  comments and one caption is not a pointer. A caption holds text and only
  these elements, each closed in the order opened, with no link inside a link:
  `em`, `strong`, `b`, `i`, `u`, `s`, `small`, `code`, `a`, `span`, `kbd`,
  `samp`, `var`, `sub`, `sup`, `mark`, `abbr`, `cite`, `q`, `time`, `bdi`, and
  the empty `br` and `wbr`. It becomes the view's summary, and anything else
  (an unclosed `table`, say) could make a browser build the view inside it. The
  page is fed to the tokenizer in steps of at most 1 KiB, with the deadline and
  cancellation checked between steps. The tokenizer compares each new attribute
  of a tag with all before it, so a tag with very many attributes is slow to
  read. At this 1 KiB step size the slowest step measured, late in a 4 MiB tag
  of distinct attributes, took about 0.11 s. Such a page holds one background
  thread until the 8-second deadline, then it is served as stored.
- **Video cards.** On the figures' worker `documents::video` reads the newest
  version of the video and its still through the Document's own connection,
  within the figure's deadline (`videos::Source::newest`). The still is decoded
  with the limits of the app's other pictures and goes into the page as a new
  JPEG of at most 640 px, never as the file Core gave. The card shows it with
  the title, the length and an Open button. Without a still it opens all the
  same. A video that can't be read gets a card that says why, without a button.
- **Opening a video from a page.** The initialization script hears a trusted
  click on the button that it inserted itself and posts `open:N` with the page's
  token. The token only keeps a page from replacing itself by a plain call: it
  proves nothing, and nothing rests on it. `documents::open_video` therefore
  takes `N` only as an index of a card on this page generation, and only while
  that page is shown, its Document is the selected one, no menu, video or Chat
  is open over it and nobody writes in the Chat beside it. The video opens in
  the reader's place, always paused and without taking the keyboard, since
  nobody can tell a person's press from a script's. The page stays parked under
  it, so Back and Escape return to the same place. Opening another record,
  another section or closing the pane ends the video. It is the version whose
  card was shown, and a card is made once for each load of the page.
- **Tagged JSON.** The same tokenizer pass collects decoded character tokens
  for all eligible HTML `pre` blocks tagged `data-agent-interface-json="1"`
  with no per-page block cap. Comments and child elements disqualify a block.
  Each block has an unmeasured 1 MiB source and decoded text guard and an
  unmeasured 8 MiB per-figure rendered HTML guard. The worker reads object
  members in order and escapes raw JSON keys and scalar values, preserving
  duplicate names and number spellings. Static nested `details` show each
  object's or array's member count, with the root and its immediate children
  open. A tree beyond depth 64 (root at 0) stays as authored. JSON-only pages
  never run checkout discovery.
- **Lazy observation, polling, and serial resolution.** When a page has
  prevalidated entries, `artifact_web::Surface` installs a per-page
  initialization script at document start before authored scripts and before
  `theme.js`. The script captures `Reflect.apply` and DOM or collection
  builtins before authored code runs, observes marked nodes with a renderer-only
  `IntersectionObserver` (600 px root margin, unmeasured prefetch margin) with
  no synchronous layout reads during attach when the observer is available,
  removes the marker attributes after recording node handles, and defines a
  frozen, non-writable, non-configurable reader property gated by a closed-over
  per-page random token. After `Notice::Loaded(generation)`, `documents.rs`
  reads the near set via `evaluate_script_with_callback`. An empty set
  arms the observer and stops the driver. The next entry wakes it once.
  The script captures the native message handler and its method at document
  start. A fresh random word for this WebView, separate from the reader and
  video token, is checked before dispatch. The notice carries no figure ID.
  Repeated crossings are coalesced until the next read and limited to one
  notice per 120 ms. Load and reveal still read immediately. A wake racing
  an empty reply causes one more read. Loading, failed evaluations and the
  fallback for unavailable observation retain the 120 ms retry.
  The serial pipeline accepts up
  to 16 in-range deduplicated IDs from one JSON string reply (rejected before
  parsing past 338 bytes, derived from 16 decimal `usize` IDs plus quotes),
  resolves one figure off-thread on a lazily spawned single serial worker
  (`code_figures::Resolver`, no additional Git concurrency) with its own
  8-second per-figure deadline (unmeasured), then dispatches that single figure
  via `evaluate_script_with_callback` and awaits its callback or a 2-second
  timeout (unmeasured). A normal callback (`true` or `false`) retires that ID
  once and immediately continues draining the batch. A timeout or dropped
  callback retires the dispatched ID, clears the remaining unattempted batch
  queue, sleeps 120 ms, and requires a fresh successful lightweight poll before
  resolving another payload so queued figures cannot pile up behind a stalled
  WebView. On empty reads under `IntersectionObserver`, the script also sweeps
  at most 16 entries per poll (with no layout reads) to prune offscreen nodes
  detached after attachment while keeping connected offscreen nodes eligible. A
  terminal `null` poll reply (zero observable marked nodes left, such as
  template-only markers or detached nodes) ends polling immediately while an
  empty string reply keeps waiting. All checks gate first on the current
  WebView `page_generation` so stale callbacks never stop or mutate a
  replacement generation, then on both `pane.visible` and
  `surface.has_live_view()`. External wakes (`documents::wake` or reveal) are
  ignored while occluded and coalesced while driving so in-flight worker
  reads are never dropped. Only the active driver pauses itself on hide, park, or
  occlusion after preserving a single already-resolved ready slot or retiring
  dispatched work, keeping the single serial worker and unattempted queued IDs
  so reveal resumes cleanly without repeating Git work or spawning overlapping
  workers. Dynamic JS values passed into `evaluate_script_with_callback` are
  JSON-encoded and native code never reads paths or content from the DOM.
  Failed DOM mutations are caught cleanly, leave original fallback content
  without stray nodes, return `false`, and retire the ID once without retry
  loops or batch starvation. Inserting a figure above the viewport
  (`bottom <= 0` when scrolled) reads post-layout scroll and calls `scrollBy`
  only for any height delta the browser has not already anchored on the document
  scrolling element (custom nested `overflow` scrollers are not adjusted), and
  settled `<details>` open/closed state is never overwritten. Before taking a
  top-card picture on initial load, `documents.rs` waits at most 2 seconds extra
  (unmeasured bound) for initial visible figures to settle and verifies the
  current `page_generation` before capturing and keeping the snapshot.
- **Finding a checkout.** The candidates are the saved folders of the
  window's panes, then the folders of the profile's agents as `/api/agents`
  reports them, each counted once, up to 64 (unmeasured candidate-folder guard,
  distinct from figure counts). Discovery runs lazily on the first Git figure
  request. Each resolves to its Git top level, one per clone (common Git
  directory), and matches when its `origin` URL as stored (not rewritten by
  `url.*.insteadOf`) is the pointer's GitHub repository in one of these forms
  only: `https://github.com/…`, `ssh://…github.com/…` (port 22 at most),
  `git@github.com:…`, or `ssh://…ssh.github.com:443/…`, and it has the commits
  as commit objects. Partial clones (`extensions.partialClone`, or a remote
  with `promisor` or `partialclonefilter`) are left out, since Git fills them
  in from the network, and so are clones whose object format is not SHA-1,
  where a 40-digit ID could name something else.
- **Reading Git.** `git`, as found on the app's own PATH, is not run at all
  when it is macOS's `/usr/bin/git` stub with no developer tools installed
  (checked once, on the file system). It runs without the
  inherited Git environment, without system or user configuration
  (`GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`), with
  `GIT_OPTIONAL_LOCKS=0`, no terminal prompt, no pager, literal pathspecs,
  `GIT_NO_REPLACE_OBJECTS=1` (a commit ID names that commit, never a local
  replacement), and `GIT_NO_LAZY_FETCH=1` with `-c protocol.allow=never` and
  an empty `GIT_ALLOW_PROTOCOL`, so no transport runs and nothing is fetched.
  A file over 16 MiB is shown as binary (`core.bigFileThreshold=16m`): Git
  compares two regular files over that size by size alone, but reads any
  other changed blob whole, and finding renames reads blobs too. So a diff
  is first listed with `--raw -z --no-renames --no-abbrev`, which reads no
  blob, and one `git rev-list --filter=blob:limit=…` names the listed blobs
  over 16 MiB. A diff that would make Git read a changed blob over 16 MiB
  is not read, so rename detection never sees one.
  A diff is read with `--no-ext-diff --no-textconv`, so no configured program
  runs, and `--submodule=short`, which overrides `diff.submodule`, so Git
  never reads inside a submodule. Its file list comes from
  `--raw -z --ignore-submodules=none` with no patch option, so that pass
  writes no patch. Its lines come from the patch, which is not read when the
  list holds a submodule. Attributes, such as which files
  are binary, come from the new commit (`--attr-source`), not from the
  checkout's files or system or user attribute files (`GIT_ATTR_NOSYSTEM=1`,
  `core.attributesFile=/dev/null`). The clone's own configuration still
  applies, as it is the person's. Diffs need Git 2.41 or later and code
  references Git 2.31 or later. With older Git a pointer is shown as its
  author wrote it. Git 2.31 does not honour `GIT_CONFIG_GLOBAL`, so there the
  user's own global configuration applies.
  A file is read with `git cat-file blob`, once `git cat-file -s` says it is
  at most 4 MiB. Per-figure unmeasured guards bound each Git command to 3
  seconds and 4 MiB of output, each figure resolution to 8 seconds, each diff
  to 2,000 changed entries before rename pairing and 100 path filters, each
  diff or code view to 20,000 rows, and each rendered Git view HTML to 32 MiB.
  What Git reads internally to produce them (the head commit's `.gitattributes`
  files along the changed paths, and delta bases) is bounded by the
  repository's own objects. Commits do not change, so answers are kept for the
  session up to an unmeasured 64 MiB cache budget by the clone that gave them
  and what Git read (eviction clears the cache and reloads cleanly from disk).
  Even on a cache hit, the resolver re-verifies the checkout on disk and
  rechecks commit presence with `git cat-file --batch-check`. Nothing is
  written to a checkout.
- **The view, memory growth, and crash recovery.** Each pointer becomes
  `<details open>`, so it collapses and expands without a script. It reads left
  to right as code does, in a page of any direction. A caption keeps its own
  direction. For one file or a code reference, its summary is the caption with
  the file's header under it, or else the header (`old → new` for a rename, and
  a file with no lines to show, a binary one included, is marked added, deleted
  or renamed, or else mode changed). A diff of several files holds one
  `<details open>` per file, under the caption or the number of files. Rows
  show old and new line numbers, the sign as text, and added and removed lines
  in the theme's `--ai-diff-*` colours, set by `views/reading.rs` for every
  theme, with each sign readable on its row's fill, and styled by
  `assets/document/theme.css`. Long lines scroll inside the view. Only UTF-8
  text is shown, and text from Git is escaped. UI-thread DOM insertion
  dispatches one figure's rendered HTML at a time through
  `evaluate_script_with_callback` (up to 32 MiB for a Git view or 8 MiB for a
  JSON view plus JSON string encoding overhead) and awaits its callback or a
  2-second timeout before resolving the next figure (on timeout or drop, the
  unattempted batch queue is cleared and a fresh poll must succeed before
  another payload is dispatched). Rendered figures stay in the
  WebKit DOM with no eviction, so web process memory grows as a person scrolls
  through many figures. Both macOS and Linux detect WebKit content-process
  termination, clear the failed surface, and show a reopen message. Reopening or
  refreshing creates a new WebView `page_generation` so lazy figure state resets
  cleanly even for the same revision. No new IPC channel, custom protocol route,
  or CSP relaxation is added.
- **Unresolved vs. resource refusals.** A pointer with no matching checkout or
  commit, a code pointer's path missing at that commit, a diff that touches a
  submodule, a binary file at a code pointer, a path or text that is not UTF-8
  or holds a NUL byte, invalid JSON syntax, or JSON deeper than 64 levels stays
  untouched as authored with no note added. When a per-figure resource guard
  refuses rendering (timeout, 1 MiB JSON source, 4 MiB Git output or file size,
  a diff with a file over 16 MiB on either side unless both sides are regular
  files over that size, which Git compares by size alone and shows as binary,
  2,000 changed diff entries, 20,000 rows, or 32 MiB Git / 8 MiB JSON rendered
  view HTML), the original authored fallback stays intact and a plain-text
  inline note (`div[role="note"]`, using default styling with no inline styles)
  states the specific limit hit. A diff's `data-paths` only filter it: a listed
  path with no change is not shown, and a diff with no changes in its paths
  shows "0 files changed".

`desktop::views::artifact_web` is the system-webview boundary. On macOS and
Linux it creates a Wry/WebKit child view only for an opened document, positions
it in the pane's content rectangle, and runs the host theme script
(`assets/document/theme.js`, built once per theme by `views/reading.rs`).
Stored HTML is not rewritten; the script changes the page in memory:

- **Colours are mapped, not erased.** Each colour in the document's own style
  rules (imported sheets too) and inline styles becomes the theme colour
  playing the same part: a neutral by where it sits between the document's own
  page and text colour, a chromatic colour by the theme colour nearest in hue,
  placed as far from the page as the authored colour was: a pale tint stays a
  tint, a deep badge under light text stays deep. Text, borders and other
  foregrounds reach the full theme colour by halfway to the text colour, where
  most text colours sit. A sheet over the body that holds most of the text, as a
  white `main` on a grey body, takes the theme's page. The fills and borders near it
  move up in step, the body behind it at most to a light tint, so that no two
  become one; no text moves. Without such a sheet a fill beyond the body is a raised
  card. A dark body with darker text, as one that names no text colour, says nothing
  about the text the document shows: it is read as a light document, from white to
  black. So is one whose text is only just lighter. White or nearly white paper over
  such a body leaves the body no place on that scale, so the body alone takes the
  light tint, and neutral text that stands on it is corrected to stay readable. The
  mapper keeps authored alpha so the browser
  composites each overlay over its actual backdrop. Cards, status colours and chips keep their meaning,
  and a document written for a light page reads correctly in a dark theme
  whatever the system appearance. Any CSS colour syntax is read, including
  `oklch()`, `lab()` and `color()`, converted through a one-pixel canvas.
- **Variables.** A custom property is mapped where it is defined when it holds
  one colour, a gradient, a colour function or a `var()` reference with a
  fallback, so CSS resolves it on each element as written. A property used as
  the channels of a colour, as in `rgb(var(--bg))` or
  `hsl(var(--background))`, directly or through aliases and their fallbacks,
  is mapped in its own format, keeping any alpha it carries. Separate
  component properties, as in `rgb(var(--r) var(--g) var(--b))`, are mapped
  together where one block defines all three; components defined in different
  blocks keep their values. A colour function whose alpha is a `var()` keeps
  that alpha; in any other colour function with a `var()`, such as
  `color-mix()`, the literal colours and channel fallbacks are mapped and the
  references kept. A `background`, `border` or other colour shorthand written
  with `var()` is mapped as a whole.
- **Left as authored:** shadows, SVG (its inline styles, rules that reach only
  SVG, state rules such as `svg:hover` included, and the colour custom
  properties it uses from outside), images, video, canvas, keyframes and any
  style sheet the page cannot read. A graphic holds the authored values of
  those properties through a host rule with no specificity, so its own rules
  (such as `svg:hover`) and inline style still win; the values are taken again
  after any change to the page, after hover and focus changes, and after a
  resize. A rule kept for SVG alone is mapped once it reaches other elements.
- **Theme changes** map from the authored values, which the script keeps, with
  no reload; so does a change of the system appearance, which can switch the
  document's own light or dark rules, and so does a resize, after it settles,
  since a media query can change the page's own colours. The document's
  transitions are held while colours are restored, measured and mapped, and in
  a document that uses `light-dark()` the theme's light or dark scheme already
  applies, so it is measured as it will be drawn.
- **Later changes** are mapped too: style elements and style sheet links (also
  inside added subtrees, when their attributes change, and when a sheet
  finishes loading), inline styles, any attribute of the root or body, and
  rules changed through `insertRule`, `deleteRule`, `replace`, `replaceSync`,
  `setProperty` and `removeProperty`. A rule changed by assigning a style
  property directly is mapped at the next of those.
- **Reading elements.** `assets/document/theme.css` gives tables, code,
  quotes, rules and links the shared reading look. It forces only their lines
  and shape; fills and text colours are defaults, so a fill the document gives
  an element keeps the text mapped for it. Unstyled form controls take the
  theme's field and text colours. Code, a code block or a table header takes
  the default fill only where all the text in it reads on it. It exposes the
  theme as `--ai-*` custom properties that a document may use.
- **Scrollbars.** WebKit can keep a native scrollbar with a stale thumb if a
  page lays out before `DOMContentLoaded`. At document start the host adopts
  a temporary sheet with just `assets/document/scrollbar.css`. This leaves
  `document.styleSheets[0]` available for scripts that add rules to the
  page's first sheet during parsing. Once the host style carries the rules
  for colour measurement, the host removes only its own adopted sheet.
  Older WebKit without constructable sheets gets the rules at this point.
  The full theme supplies the thumb colour and keeps the rules after the
  reading styles.
- **Coloured text** the document sets is measured against the fill it is drawn
  on once the page is mapped. Where it reads below 4.5:1, the colour in its
  declaration moves toward white or black, whichever is the smaller move,
  until it reads on every fill the declaration meets. Neutral text, text over
  an image, SVG, and `var()` colours defined below the root or body are left
  as mapped.
- **Widths and spacing.** The body holds the column and its margins, so a page
  that sets `width: 100%` stays inside the view. Padding for code and table
  cells, sideways scrolling of code blocks and the limit on pictures wider
  than the column sit in the cascade layer `ai-defaults`: any unlayered rule
  of the document wins. In a document with layers of its own, a style element
  placed first declares this layer, so the document's layers win too.
- **Links, inline code and quotes** take the theme's link, code and muted
  colours unless those would read below 3:1 against the fill behind them
  (translucent fills laid over what is behind them); then they keep the colour
  mapped for that fill, or take the theme's text or page colour, whichever
  reads, when the document gives them none. A part of a link with its own fill
  is checked the same way. All of them are checked again shortly after any
  change to the page (a selector such as `.selected + a` reaches beyond the
  changed element), after a resize, after a transition or animation ends, and
  after hover, focus, press and form input when the document has rules for
  those states.
- **Selection.** Selected text keeps its own colour over a translucent accent,
  as in native readers, unless the document styles its own selection.

Layout and media keep their authored presentation. The web view is a native
rectangle laid over the pane card, so where it meets the card's rounded bottom
corners it would cover them and the focus outline. While laying out, each card
notes its inside for its window (`pane_cards` calls `artifact_web::note_card`;
a window forgets its cards each time it renders, so a closed pane's card is
never found). A web view whose bottom corners meet a card's handles only those
corners: on macOS it rounds its own layer to the card's inner radius
(`round_bottom_corners` in `webview-host`, beside `artifact_configuration`, since
the app crate forbids unsafe code), choosing the corner pair from the layer's
effective flip; on Linux, where the view is a separate X11 child window that
can only be clipped to aliased steps, it stops one pane radius short of the
card's bottom and the card's own surface shows in that strip. A view beside a
panel meets only the card's outer bottom corner and handles that one; only a
view that meets neither bottom corner, such as one above a footer, stays
square. The tradeoff on Linux is a strip of the pane's surface colour under a
page that paints its own background.
Under the page lies the theme's page colour, which shows through the track of
its scroll bar. WebKitGTK lays its own white or near-black there each time a
page turns light or dark, so `Surface::ground_last` lays the theme's again
after it: once a page has loaded, and after the script of another theme has run.
Where a view stands is `desktop::views::web_placing`, which knows nothing of
the page: its place in the pane, those corners, what is cut out of it, whether
it is hidden, parked or has the keyboard. `artifact_web::Surface` holds one.
On macOS a page press selects the pane. When the page goes away or a menu
opens, `release_focus` returns the keyboard to the parent only if the first
responder in the page's own window is the web view or one of its descendants.
That leaves typing in another Document uninterrupted.
The view is hidden while native overlays or pane dragging need that space. A
saved view pane lives while its pane is in the layout (quick views live in
`QuickViews`, and Access is dropped whenever hidden so its browser stream ends):
when another tab or workspace hides a saved view pane, its web view is hidden
and kept, with its scroll, and shown again in place. What plays in its page is
paused by a script then, which the page's own code can undo. The tradeoff is one idle web view per hidden open
document. Closing the document or its pane releases the web view, so
reopening starts a fresh document runtime. Native terminals, menus and report views do not use WebKit.
WebKit's platform processes belong to the renderer; the app adds no daemon.
Linux uses WebKitGTK on X11, with XWayland on Wayland desktops and WSLg;
the integration and event loop are described below.

Documents use a private in-memory URL, an ephemeral browser session and a
content policy that permits inline HTML/CSS/JavaScript, SVG, canvas and data
assets but blocks external resources, network requests, frames and form
submission. A Document kept from a peer's share is served with
`script-src 'none'` and `worker-src 'none'` in that policy instead, its other
directives unchanged: its own scripts never run, while the reader's theme and
focus scripts, injected as user scripts the policy does not govern, still do.
The reader's **Headings** menu lists a document's `h1` to `h6`, read off the
UI thread with `html5ever`'s tokenizer from the page as it is made, skipping
raw text and `template` contents as the page's own parser does; choosing one
runs a fixed script of the reader's with that heading's number alone, which
scrolls it into view and returns nothing.
Finding text in a Document is the page's own work: `Surface::find` asks WebKit's
`window.find`, held by a script of the reader's from before any authored code, which
selects the next place and scrolls to it. It sees text as it is laid out, across
markup, and answers only whether there is one, so the bar counts no places. Each
letter and step is asked at once, the page takes them in order, and the last answer
counts. The bar goes with the page it was opened over (`page_generation`).
Navigation, downloads, new windows and permission requests are
denied. WebRTC peer connections are disabled in native WebKit preferences before
loading content, because CSP does not govern their sockets. On macOS this uses WebKit's
private preference SPI; Linux uses its public settings API. Both are checked at runtime; if unavailable or ineffective, HTML
rendering fails closed. The supplied configuration explicitly keeps an ephemeral
data store. The sole JavaScript bridge reports pointer focus to select the owning
pane; it exposes no terminal commands, filesystem access or Agent Interface Core API.
This isolates the integration, but does not make arbitrary animations free:
visible documents still consume WebKit CPU and memory according to their code.

Browser render reconciliation tracks separate structural and selection revisions
on `WindowLayout` alongside `workspace_profiles::Registry` revisions so steady
and tab-switch frames perform zero `LeafIndex` rebuilds and zero full-library
walks, sharing one `LeafIndex` on structural mutations (with hidden-terminal
restart state reconciled per roster poll). `LiveAgents` diffs roster polls incrementally to
reuse unchanged `Rc<Status>` entries and caches swarm stage labels until the
next elapsed or overdue minute boundary; `Runs::of` lazily indexes larger run
lists by registration ID, and `Access` grouping uses hash lookups to stay linear
in the number of agents and swarms.

## Dependencies and licences

The project is MIT-licensed. [`Cargo.toml`](Cargo.toml) declares dependency
versions, `Cargo.lock` records the resolved graph, and `deny.toml` checks licences,
advisories and permitted sources.
The audit runs separately for both architectures on macOS and Linux. Wry uses
system WebKit on macOS and GTK/WebKitGTK on Linux; unused Android dependencies
are not part of a supported build. The GTK compatibility patch and narrow
build-time advisory exception are described below.

- **`async-executor` 1.14.1:** MIT OR Apache-2.0, locked for the Linux
  accessibility and asynchronous service stack. This replaces yanked 1.14.0
  and fixes its executor-teardown use-after-free regression.
- **GPUI (`gpui-pre`, `gpui-pre-platform` and `gpui-pre-macos`):** native windowing and GPU drawing,
  pinned to 0.3.9. Apache-2.0. The app uses `gpui-pre-platform` as
  `gpui_platform` to select the native platform on macOS. The macOS backend is
  [vendored with local macOS patches](native/gpui-macos/README.md):
  window focus queries reach the content-view accessibility adapter, and the
  adapter starts with the window's current key status. A web page that is the
  window's first responder keeps plain Cmd+C and Cmd+A. Escape or an arrow held
  down is told as held, not as a press for each repeat. Dragged images
  (PNG, TIFF or JPEG) are staged to private temporary PNG files via `tempfile`
  3.27.0. Accessibility is primed
  on window creation so the first external query sees the rendered text tree.
  This builds accessibility data during rendering even before a client connects;
  it trades some rendering work for reliable first-use dictation detection.
  The app wraps GPUI's platform to provide the interface size setting: the
  wrapper multiplies each window's display scale by the chosen size and
  converts logical coordinates at the boundary, so views stay unaware of it.
  Text input handlers are registered through the same module, so input-method
  candidate windows follow the caret. The wrapper also sends a pointer move
  before a file drag enters or drops on a window: GPUI treats nothing as
  hovered while the last input was a key press, and does not count a file
  drag as pointer input, so a drop just after typing would reach no pane.
  GPUI sets a window's minimum size only as the window opens. As the interface
  size changes, `zoom.rs` lets a window smaller than that grow to it, at most to
  the screen's size, which on X11 is that of all monitors together as the app
  started. A maximized or hidden window grows only once it is restored and
  shown. The system's own minimum size of an open window (`NSWindow`'s
  `contentMinSize` through `webview-host`, X11's `WM_NORMAL_HINTS` through
  `x11rb`) only ever gets smaller: xfwm4 neither maximizes nor restores a window
  to less than it, and on macOS a larger one may not fit the next screen. So an
  open window can still be made too small by hand. A tiling window manager may
  refuse both.
  On Linux the app draws through X11 only, so a Wayland desktop shows it under
  XWayland. There, unless `GPUI_X11_SCALE_FACTOR` or `Xft.dpi` (looked up as
  GPUI does, through `x11rb`'s resource database) sets a scale, or the host is
  WSLg, GPUI's guess from the screen's pixel density is replaced by the
  compositor's: `GDK_SCALE`, else 1. The first window measures GPUI's scale,
  keeps the correction for every window, and resizes itself to the size it
  asked for; its first placement still uses GPUI's scale. The minimum size that
  GPUI sets on X11 leaves the display's scale out. The interface size setting
  shows the person's own size, never the correction.
  The macOS artifact web view sits outside GPUI and is positioned and zoomed
  separately, and rounds its own bottom corners where they meet a pane card's.
- **GPUI test support:** the app's dev-dependency on `gpui` turns on its
  `test-support` feature, so view tests run headless in a `TestAppContext`
  (onboarding's first-run choices, text fields). Cargo leaves the feature out
  of normal and release builds. It adds these crates to test builds only:
  `atomic`, `bit-set`, `bit-vec`, `borsh`, `borsh-derive`, `convert_case`,
  `crossbeam-queue`, `fixedbitset`, `fnv`, `futures-concurrency`, `pollster`,
  `postage`, `proptest`, `proptest-macro`, `quick-error`, `rand_xorshift`,
  `rusty-fork`, `unarray` and `wait-timeout`, each MIT, Apache-2.0 or both.
- **`raw-window-handle` 0.6.2:** the window handle traits that wrapper
  forwards. MIT OR Apache-2.0 OR Zlib, pinned exactly; GPUI already builds
  this version, so it adds no package.
  The dependency graph remains unchanged.
- **Bundled colour themes:** colour values from MIT-licensed theme projects
  (Dracula, One Dark Pro, Tokyo Night, Catppuccin, Nord, Gruvbox, Solarized,
  GitHub Primer, One Light), stored as the app's own theme JSON. Their
  copyright notices are in
  [`packaging/extra-notices.txt`](packaging/extra-notices.txt). No code is
  taken from them, and no crate is added.
- **Bundled Lucide icons:** curated SVG subset from Lucide 0.460.0 (ISC, with
  portions from Feather under MIT), notice retained in
  [`crates/app/assets/icons/LICENSE-lucide`](crates/app/assets/icons/LICENSE-lucide).
- **`libghostty-vt` 0.2.2:** terminal emulation behind the `term` boundary, pinned with
  its native binding, `libghostty-vt-sys` 0.2.2, which `term` lists only to hold that
  pin. Both MIT OR Apache-2.0; Ghostty's core is MIT-licensed.
  The local `native/libghostty-vt-sys` patch (MIT OR Apache-2.0; `LICENSE`
  reproduces the MIT licence from that commit) lets `LIBGHOSTTY_VT_SYS_CACHE_DIR` move Zig's build cache out
  of Cargo's `OUT_DIR`; `.cargo/config.toml` sets it to `.native/zig-cache`,
  so a clean build reuses Ghostty's compiled core in about a second instead
  of about a minute.
- **`rusqlite` 0.41.1:** transactional access to the existing SQLite library format.
  MIT. Its bundled SQLite uses SQLite's public-domain dedication. Runtime limits
  bound values; serialization writes the initial database through an open file handle.
- **`libc` 0.2.191:** Unix constants for nonblocking configuration reads in the app,
  the existing process integration, and resident-memory readings in
  the terminal tests and the benchmark; `native-fs` uses its system types, and
  on a Mac the bench of `crates/code`'s watch its clock and counters.
  MIT OR Apache-2.0.
- **`wry` 0.57.1:** system WebKit child views for HTML Documents on macOS
  and Linux, pinned exactly. MIT OR Apache-2.0.
  The [local patches](native/wry/PATCH.md) enable the Linux process sandbox
  before view construction and adapt native embedding, focus and input.
  Wry does not render terminals or supply a bundled browser engine.
- **`cosmic-text` 0.19.0:** lays out text on Linux for GPUI. MIT OR Apache-2.0.
  The release shapes a character that no font has with every face of the system,
  each time it comes, and neither it nor GPUI has a way to change that from
  outside. The [local copy](native/cosmic-text/PATCH.md) passes over the faces
  that have none of the missing characters. What it reads of each face is kept
  until the fonts change. The copy goes when upstream first asks a font which
  characters it has. The app's tests also use it directly.
- **`gtk` 0.18.2, `gdkx11` 0.18.2 and `webkit2gtk` 2.0.2:** MIT-licensed Rust bindings, pinned
  exactly, for the Linux system WebKitGTK 4.1 runtime, native security settings
  and GTK event dispatch. `soup3` 0.5.0, also MIT and one that `webkit2gtk`
  brings, makes the headers a video is served with. Their MIT `glib` 0.18.5
  dependency uses the local
  `native/glib` backport of upstream gtk-rs-core#1343, fixing the mutable
  output-pointer bug in `VariantStrIter` (RUSTSEC-2024-0429); an optimized Linux
  regression test in `webview-host`, its one direct user, exercises both
  iteration directions. GTK and WebKitGTK remain dynamically linked system
  libraries, installed and updated through the distribution's package manager.
- **`target-lexicon` 0.12.16:** Apache-2.0 WITH LLVM-exception; build-time
  target detection through GTK's `system-deps`. GTK's build-time
  `proc-macro-error` 1.0.4 is unmaintained (RUSTSEC-2024-0370), with no vulnerability
  in that advisory; the narrowly documented audit exception remains until the
  GTK3 binding graph can be replaced.
- **`gpui-pre-linux` 0.3.9:** existing Apache-2.0 platform implementation,
  now selected explicitly for the X11 host needed by embedded WebKitGTK.
- **`zbus` 5.19.0:** speaks D-Bus for GPUI on Linux. MIT. The
  [local copy](native/zbus/PATCH.md) ignores header fields and flags that it does
  not know, over which the release ends the connection (RUSTSEC-2026-0724, fixed
  upstream in 6.9.0 alone). The copy goes when GPUI's Linux backend and
  `accesskit_unix` use that version. The app uses it directly only in the test of
  this change.
- **`hyper` 1.12.0, `hyper-util` 0.1.21, `http-body-util` 0.1.5 and `tokio` 1.53.3:**
  MIT HTTP/runtime dependencies, pinned exactly, for HTTP over a connected
  Unix socket after the peer identity check.
- **`rustix` 1.1.6:** effective-UID access for that check. MIT OR Apache-2.0
  OR Apache-2.0 WITH LLVM-exception. The app also uses this pinned workspace
  dependency for safe nonblocking pipes and owned discovery-process cleanup.
  Its `event` feature gives `poll(2)` to the screencast client's reads and to
  `agent-interface-tmux`'s bounded command captures. `crates/code` opens the
  files of a worktree with it, each folder in the one above it, and on Linux
  takes from it the kernel's reports of changed files (`inotify(7)`) and the
  wait for them, without `unsafe` code of its own. Test fixtures use it to
  check process liveness and probe private Unix sockets.
- **`objc2-web-kit` 0.3.2:** Zlib OR Apache-2.0 OR MIT bindings, pinned exactly, used by
  `webview-host` on macOS to configure WebKit peer connections and its
  ephemeral data store before document execution. That crate also rounds a
  Document's `WKWebView` and takes its picture as a PNG, with the workspace's
  `objc2` 0.6.5, `block2` 0.6.2 and `objc2-foundation` 0.3.2 (each MIT); the
  app calls its safe functions.
- **`sha2` 0.10.9:** existing MIT OR Apache-2.0 workspace dependency, also used directly by
  `app` (document pictures, additions, shell bindings and profile request journals), by
  the document adapter to verify the server-provided HTML digest and by the
  roster to check library snapshots' digests. With `serde_json`, it is also a
  build dependency of `term`, whose build script checks the native patch
  against `native/ghostty.json`. The benchmark's stress fixture uses both for
  its served profile's replies and its Documents' digests, and records the
  SHA-256 of each app build it launches. The `install` crate's tests use `sha2`
  0.11.1 to write the digests of fixture releases.
- **`html5ever` 0.39.0:** MIT OR Apache-2.0, pinned exactly. Its tokenizer
  finds Git pointers and tagged JSON in Documents. `Cargo.lock` already listed it through
  Wry's Android target, so no version is added; macOS and Linux builds now
  also compile `markup5ever` 0.39.0, `tendril` 0.5.1, `web_atoms` 0.2.6,
  `string_cache` 0.9.0 and `string_cache_codegen` 0.6.1 (MIT OR Apache-2.0),
  and `phf_codegen` 0.13.1, `precomputed-hash` 0.1.1 and
  `new_debug_unreachable` 1.0.6 (MIT). On macOS `phf`, `phf_shared` and
  `phf_generator` 0.13.1 (MIT) are new to the build as well.
- **`agent-interface-core-release` 0.1.0 (vendored):** Agent Interface Core's release
  verifier, from agent-interface-core `crates/release` at commit `116f1551`,
  MIT. Its sources are unchanged; its manifest writes out the workspace
  fields. It uses `minisign-verify` 0.3.0 (MIT, no dependencies of its own),
  `semver` 1.0.28 and `sha2` 0.11.1 (MIT OR Apache-2.0), pinned exactly to
  the versions Agent Interface Core builds it with. `sha2` 0.11.1 brings its own
  `digest` 0.11.3, `block-buffer` 0.12.1, `crypto-common` 0.2.2,
  `hybrid-array` 0.4.15, `const-oid` 0.10.3 and `cpufeatures` 0.3.1 (MIT OR
  Apache-2.0), beside the workspace's `sha2` 0.10.9.
- **`semver` 1.0.28:** MIT OR Apache-2.0, pinned exactly as above. The
  `roster` crate also uses it to compare the version a service reports with
  the lowest Agent Interface Core the app supports, and the `install` crate to read the
  installed Core's version, the lowest a release may have, and to refuse
  a release below that same minimum.
- **`tar` 0.4.46:** MIT OR Apache-2.0, pinned exactly with default features
  off, as Agent Interface Core pins it; reads Core's release archive in the
  `install` crate. It adds `filetime` 0.2.30 (MIT OR Apache-2.0). The existing
  **`flate2` 1.1.10** (MIT OR Apache-2.0), now pinned exactly there,
  decompresses the archive.
- **`minisign` 0.10.0:** MIT, development only. It signs fixture releases in
  the `install` and `release` crates' tests and the installer tests' example program. Its
  `scrypt` 0.11.0, `salsa20` 0.10.2 (MIT OR Apache-2.0), `ct-codecs` 1.1.8
  (MIT), `rpassword` 7.5.5 and `rtoolbox` 0.0.6 (Apache-2.0) are in test
  builds only.
- **`base64` 0.23.1:** MIT OR Apache-2.0, pinned exactly. The roster sends a
  skill folder's files to the Agent Interface Core service in Base64 and carries a
  remote terminal's data in Base64 frames, and the app reads the screencast
  frames of agents' browsers from Base64. The benchmark encodes the inline
  images of its stress-test Documents with it.
- **`serde` 1.0.230, `serde_json` 1.0.157, `uuid` 1.28.0 and `tempfile` 3.27.0:** existing workspace
  dependencies. `tempfile` 3.27.0 is a caret requirement, used in production by the
  app, `store`, `install` and `native/gpui-macos` (pinned `=3.27.0` for drag
  image staging) for atomic writes and staging, by `roster` for the unnamed
  file a streamed Document is staged in, and by `test-support` and the
  benchmark for private tmux and work directories.
  Each is MIT OR Apache-2.0.
- **`pulldown-cmark` 0.13.6:** MIT-licensed CommonMark parser, pinned exactly
  with default features off, behind the one Markdown reader that skills,
  policies, answers, conversation messages, interaction messages and
  plan step details use (`views/markdown.rs`).
  Authored messages treat a leading `---` as a rule rather than front matter.
  It adds tables,
  strikethrough and task lists; the app draws the parsed blocks natively.
  Its transitive `unicase` 2.10.0 dependency (MIT OR Apache-2.0) supplies
  case-insensitive matching for Markdown reference labels.
- **`tracing` 0.1.44:** MIT-licensed structured diagnostic events in app, tmux
  and roster; pinned exactly. **`tracing-subscriber` 0.3.23** and
  **`tracing-appender` 0.2.5** (MIT, exact pins) provide the app-owned JSON
  formatter, reloadable filter and nonblocking background writer. The small
  app-owned file writer adds size-based rotation and explicit write-health
  reporting; it does not implement another logging facade.
- **`tungstenite` 0.30.0:** MIT OR Apache-2.0, pinned exactly with only its
  `handshake` feature: the client of an agent's Chrome DevTools page
  endpoint on `127.0.0.1`, for its screencast, without TLS. It adds `sha1` 0.11.0, `digest` 0.11.3, `block-buffer`
  0.12.1, `crypto-common` 0.2.2, `hybrid-array` 0.4.15, `const-oid` 0.10.3,
  `cpufeatures` 0.3.1, `rand` 0.10.4, `rand_core` 0.10.1 and `chacha20` 0.10.2
  (each MIT OR Apache-2.0), and `data-encoding` 2.11.1 (MIT).
- **`image` 0.25.10:** MIT OR Apache-2.0, pinned exactly with its `gif`, `jpeg`,
  `png`, `tiff` and `webp` features. It decodes the screencast's frames off the UI
  thread, and a conversation's images, within limits, to their thumbnails and
  full views; it also turns an image added to a message into a format Agent
  Interface Core takes, such as a TIFF from the clipboard into PNG. It was already in the graph
  through GPUI, which enables those formats too.
- **`png` 0.18.1:** MIT OR Apache-2.0, pinned exactly to the version `image`
  uses, with no features. It streams a converted image's PNG in small pieces,
  where `image`'s own encoder compresses the whole image into memory first.
- **`objc2-app-kit` 0.3.2:** Zlib OR Apache-2.0 OR MIT, pinned exactly, macOS
  only. `NSEvent` supplies the system double-click interval for the peer panel.
  With `NSAccessibility`, `NSApplication`, `NSResponder`,
  `NSRunningApplication` and `NSWorkspace`, Open in Chrome yields
  activation to the agent's Chrome process and activates it, as macOS 14
  expects, or activates it directly on earlier versions; and
  `NSWorkspace.accessibilityDisplayShouldReduceMotion` reads macOS Reduce
  Motion without spawning a subprocess. It and the workspace's
  `objc2` 0.6.5 (MIT) were already in the graph through GPUI.
- **`objc2-core-services` 0.3.2:** Zlib OR Apache-2.0 OR MIT bindings, pinned
  exactly, macOS only, with only `FSEvents` of the frameworks it covers.
  `native-fs` hears of changed files through it, for `crates/code`. With it
  `native-fs` uses
  `dispatch2` 0.3.1 and `objc2-core-foundation` 0.3.2 (each Zlib OR Apache-2.0
  OR MIT), which were already in the graph through GPUI.
- **`chrono` 0.4.45:** MIT OR Apache-2.0, pinned exactly with only its `clock`
  feature. It names local days and times for records and messages without
  `unsafe` code in the app. GPUI already builds the same version and feature,
  so it adds no package to the graph.
- **`futures` 0.3.34:** MIT OR Apache-2.0. Channels, streams and futures that
  carry results from the app's background work to its windows.
- **`toml` 0.8.23:** MIT OR Apache-2.0, pinned exactly. Reads the design tokens
  and the app's `settings.toml`.
- **`uzers` 0.12.2:** MIT, pinned exactly with default features off. Looks up
  the current user's ID and home folder for the library location, the shell
  servers and the diagnostics' ownership checks in the app, and the current
  user's ID (for ordinary-shell socket/lock ownership checks) and home folder
  of `tmux`'s shells when `HOME` is unset.
- **`unicode-bidi` 0.3.18** (MIT OR Apache-2.0, pinned exactly) supplies
  bidirectional character classes. The app escapes right-to-left letters
  and Arabic numbers (classes R, AL and AN) in command requests, grants and
  runs so text layout preserves argument and path order.
- **`unicode-segmentation` 1.13.3:** MIT OR Apache-2.0, pinned exactly.
  Grapheme boundaries for the app's text fields, theme editor and selection,
  and for cutting long lines in `code-text`.
- **`unicode-width` 0.2.2:** MIT OR Apache-2.0, pinned exactly to the version
  GPUI already brings. `code-text` estimates with it where the pieces of a long
  line stand before they are shaped, and breaks lines by it.
- **`unicode-linebreak` 0.1.5:** Apache-2.0, on Linux only, pinned exactly to the
  version `cosmic-text` brings. The code view cuts a line into words with it as
  `cosmic-text` does, to add up their widths. With two versions the cuts could
  differ, so `cargo deny` allows only one.
- **`ropey` 1.6.1:** MIT, pinned exactly, without the features that count other
  line ends than a line feed. Holds the text of the file open in `code-text`:
  an edit, a line and a UTF-16 offset are found without walking the file, and
  a background job reads a copy that costs nothing.
- **`imara-diff` 0.2.0:** Apache-2.0, pinned exactly with default features off.
  Compares the lines and words of that text with its base in `code-text`.
- **`unicode-properties` 0.1.4:** MIT/Apache-2.0, pinned exactly with only its
  general categories, with which `core`, `store`, `tmux` and the app's name
  field classify the characters of names and queries, such as keeping out
  control, format and separator characters.
- **`caseless` 0.2.2:** MIT, pinned exactly. Full Unicode case folding for
  attachment filters in `core`.
- **`memchr` 2.8.3:** Unlicense OR MIT. Fast byte searches in the `tmux`
  control-mode decoder, `term`'s escape-sequence scanning, `code-text`'s colouring, and `app`'s
  Document marker precheck and HTML tag-boundary scanning.
- **`regex` 1.13.1:** MIT OR Apache-2.0, pinned exactly. Finds plain text,
  whole words and regular expressions in `code`'s searches. It never
  backtracks, so one find takes time in proportion to the length of its line,
  and between two finds a search can be stopped. GPUI already brings this
  version, so it adds no package.
- **`thiserror` 2.0.21:** MIT OR Apache-2.0. The error types of `store`,
  `term`, `tmux` and `code-text`.
- **`signal-hook` 0.4.5:** MIT OR Apache-2.0. Lets `test-support` stop the
  private tmux servers of tests and benchmarks on an interrupt. The
  benchmark's agent-style output generator also watches for resizes with it,
  and `stress launch` notes SIGINT, SIGTERM and SIGHUP with it, to stop the
  run it supervises in order.
- **`x11rb` 0.13.2:** MIT OR Apache-2.0, pinned exactly, Linux only. Sets
  decoration hints on the app's own X11 windows.
- **The benchmark's macOS display stack:** `block2` 0.6.2 (MIT),
  `objc2-foundation` 0.3.2 (MIT), and `dispatch2` 0.3.1,
  `objc2-core-foundation`, `objc2-core-graphics`, `objc2-core-media`,
  `objc2-core-video` and `objc2-screen-capture-kit` 0.3.2 (each Zlib OR
  Apache-2.0 OR MIT), with the workspace's `objc2`. Gates 2 to 4 capture
  windows with ScreenCaptureKit and list windows and post key events through
  Core Graphics. They are the versions GPUI's macOS backend uses, so they add
  no second copies.

The tmux inside the macOS package is C code outside Cargo's graph, so
`packaging/tmux/sources.json` pins it and its libraries, all linked statically:

- **tmux 3.8a:** the terminal multiplexer. ISC, with BSD-licensed stand-ins for
  functions a system may lack.
- **libevent 2.1.13:** its event loop. BSD-3-Clause; built without OpenSSL.
- **utf8proc 2.12.0:** the width of wide characters and emoji. MIT, with data
  under the Unicode licence.
- **jemalloc 5.4.0:** memory for the whole process. BSD-2-Clause. On macOS 26
  tmux could crash, as the system's allocator returned memory that was not zero
  (tmux issue 5385), and tmux recommends jemalloc there.
  jemalloc takes the system allocator's place in `zone.o`, which nothing refers
  to, so the build has the linker take in the whole archive and stops if that
  part is missing.

`deny.toml` ignores eight advisories, each for an unmaintained crate with no
known vulnerability: `proc-macro-error` (RUSTSEC-2024-0370, through GTK, above),
`paste` (RUSTSEC-2024-0436, through GPUI's `metal` and `image`), `rustybuzz`
(RUSTSEC-2026-0206, through GPUI's `usvg`), `ttf-parser` (RUSTSEC-2026-0192,
in `gpui-pre` and `usvg`), `zvariant`, `zbus_names` and `zvariant_derive`
(RUSTSEC-2026-0370, RUSTSEC-2026-0371 and RUSTSEC-2026-0372, through GPUI's
Linux backend, `accesskit_unix` and `zbus` 5) and `chrono` (RUSTSEC-2026-0543,
with no safe upgrade). Beside the allowed licences, it makes three narrow
exceptions: Apache-2.0 WITH LLVM-exception for `target-lexicon` (above), and
MPL-2.0 for `cbindgen`, a build dependency of GPUI's Apple backend, and
`option-ext`, through `dirs-sys`, each unmodified.

The native terminal source is prepared from a pinned Ghostty commit plus
[`native/ghostty.patch`](native/ghostty.patch). Among its changes, the patch
discards an operating system command (OSC) longer than 1 MiB, tmux's default
input limit, so a sequence that never ends holds bounded memory. When a
two-column Unicode scalar reaches the last column with only one cell left,
both scalar and batched printing preserve an occupied or styled cell there,
as tmux does. An unused cell receives a spacer for reflow and copying, but
not the active pen or hyperlink, so it draws blank as tmux leaves it. With
autowrap on, a character that a variation selector, a second regional
indicator or another joining code point widens in the screen's last column
stays there and the following text wraps, as in tmux's grid; a lone regional
indicator takes one column there, as tmux gives it, also with autowrap off.
tmux's own client draws only the first code point of such a cluster, or a
blank cell on a full redraw, so the pane can show the whole cluster in that
cell where a tmux client does not. The kept cluster stays one column wide when
the engine itself reflows the pane, which happens only for a resize the app
cannot rebuild from tmux, where tmux widens it again. With autowrap off, tmux
replaces the character in the last column with a variation selector or second
regional indicator that follows, where the engine keeps the character and
drops what follows. The patch also makes Ghostty's build give Zig's cache the
same names on every machine: the build's own tools are compiled for the baseline
CPU, unless the library is built with the `native` one, and Highway's headers are
installed one by one, in the order of their names.
Without it a runner with another CPU or disk than the one that filled the cache
compiles the terminal core from nothing. The preparation
script checks the source and patch digests and reuses immutable prepared directories. See
[the native build instructions](CONTRIBUTING.md#the-terminal-engines-native-build)
for Zig, build modes, CPU targets and offline builds.

## Reading the code

Start with `core::Layout` for the saved model and `app::library` for storage and
per-window reconciliation. `app::panes` owns terminal workers; `app::view` draws
their snapshots. `app::desktop` provides the product UI. Read `tmux::control` and
`tmux::recovery` for the wire protocol, then `term::Terminal` for the engine
boundary. Tests that start tmux use `test_support::TmuxServer` to isolate their
servers from real sessions.

## Native distribution

`scripts/package.py` builds the product binary in release mode for the host,
with Ghostty explicitly set to `ReleaseFast` and the baseline CPU target. It
packages embedded UI assets, the app icon from `packaging/icon/`, dependency
notices and source/build metadata.
macOS receives an ad-hoc-signed `Agent Interface.app` bundle; Linux receives a glibc
binary linked to the system desktop libraries. Neither package includes a
language runtime, build toolchain or application daemon. The
installer then installs Agent Interface Core from its signed release, as described
below; first run finds the `agent-interface` command and runs its own setup.

The macOS bundle also carries tmux 3.8a, at `Contents/Helpers/tmux`, for a Mac
that has none; [the app's own tmux](#the-apps-own-tmux) says how it gets to
its place. `scripts/build_tmux.py` builds it on the
Mac that builds the package, for that Mac's processor, from the archives that
`packaging/tmux/sources.json` pins by SHA-256. It is one file, linked against
the system's libraries alone, for the app's own minimum of macOS 11.0, and
signed ad hoc under an identifier that stays the same between builds. The build
stops if one of these does not hold, if another memory page size than the
processor's was chosen, or if the file names the folder it was built in. The
parts inside it are listed under [Dependencies](#dependencies-and-licences).
`scripts/check_package.py` unpacks the finished archive and checks that this
tmux runs, that both signatures hold and that every part's licence is there.
The Linux packages have no tmux.

Archive transfers use curl's progress bar; quiet commands emit elapsed-time
updates from a shell helper that is stopped and reaped when the command
finishes. No extra
progress library is required. Each run resolves the latest release to a fixed tag
before fetching its checksum and archive, so retries cannot switch releases.
Downloads resume from a private cache beside the
installation, protected by the installer lock and keyed by the published SHA-256
checksum. Five attempts with exponential backoff tolerate interrupted connections;
a 60-second stalled-transfer timeout replaces a total download deadline. A later
installer run reuses partial or verified bytes for the same checksum. A changed
checksum invalidates the cache, and range rejection or checksum failure starts a
fresh transfer. Verification still precedes extraction and execution. WSL runtime
installation and its sudo prompt occur after the archive is verified, so a long
download does not consume the authorization window.

The installer trusts GitHub for the app archive itself. The archive and its
checksum come from the same GitHub release, and the installer
checks no signature of its own over them, so it trusts the GitHub account,
the release and the HTTPS connection for the app itself: the checksum detects
corruption, not a replaced archive. The macOS `codesign --verify` check covers
only the bundle's ad-hoc signature, which anyone can make. A person can check
an archive's build provenance by hand with `gh attestation verify`, as
`SECURITY.md` describes; the installer does not. Agent Interface Core, by contrast,
is trusted only through the release key's signature, as described below, but
that check is made by the app binary just downloaded, with the key built into
it: it is only as authentic as that app archive.

The shell installer verifies the archive checksum and target, stages a
per-user replacement, and preserves the data directories. Linux desktop and
window identifiers use `io.github.eandualem.agent-interface`; macOS uses the same
bundle identifier. The `agent-interface-app` package builds the executable
`agent-interface-desktop`. Release archives use `agent-interface-<target>.tar.gz`.
The installer replaces only an installation and launchers that carry its own marker, and rolls
back the app and launchers on failure. The ordinary-shell registry in the user's private socket directory maps
a library directory and database identity to its tmux socket. The directory
is `$TMUX_TMPDIR/agent-interface-UID`, following tmux's own socket folder, or
`/tmp/agent-interface-UID` when `TMUX_TMPDIR` is unset or empty, so a test
build with a private `TMUX_TMPDIR` never shares the installed app's registry.
A relative `TMUX_TMPDIR`, or one too long for the registry's socket paths
within the platform's Unix socket limit, is refused with an error when the
registry is first used, rather than failing later as a shell starts.
Opening a library only logs that error. A rename preserves
both identities. Registration is serialized and committed atomically before
publishing the portable `.shell-server.json` marker. A hard link kept outside
the library indicates whether the source still holds its marker. It lives
beside the registry when possible, otherwise in a private sibling directory
on the source volume. A different filesystem identity requires the owner's
choice when the original disappears and matching sessions remain. This
distinguishes an intended destination from a backup carrying the same marker.
After a device-number change at the same path, explicit recovery checks the
recorded directory and database inodes, database creation time, and marker
key and token. A known creation time is required because a replacement
database can reuse an inode while the marker remains intact.
The private witness and the marker must still be the same
user-owned regular file on the current device, and the server must contain a
saved pane's session. A copy at the old path is refused when any of this
evidence is missing or differs. Moving the copy to a different path allows
the usual explicit move checks. A copy that presents all the same evidence,
such as a block-for-block clone, is indistinguishable from the original volume
during explicit recovery.
The guide covers recovery across volumes and after a manual move.
The Linux launcher uses the packaged Agent Interface icon.
Under WSL, the installer installs missing Ubuntu runtime packages through apt
and registers its desktop entry in `/usr/share/applications`, which
WSLg scans for Windows Start integration. These steps require sudo; the app and
Agent Interface Core still run as the invoking user. The system entry carries the installer
marker and home directory, is checked before replacement, and participates in
launcher rollback. An ordinary Linux desktop keeps its per-user XDG launcher.

Linux windows request client decorations and draw a matching right-side caption
with minimize, maximize/restore and close controls, plus invisible resize edges.
On a tiling window manager (known by `XDG_CURRENT_DESKTOP`, else by its IPC
socket), which places and frames windows itself, they request server
decorations and draw no caption or resize edges.
The app sets Motif decoration hints on its own X11 windows through pinned
`x11rb` 0.13.2 (MIT OR Apache-2.0), so an opaque caption also works without
a compositor or GTK shadow extensions, including the WSLg X11 host. Theme
variant hints follow the selected appearance. A failed X11 connection retains
GPUI’s decoration fallback; window-manager ownership and functions are unchanged. macOS retains the native traffic lights. Linux uses
DejaVu Sans Mono (the documented runtime font) for terminal cells, avoiding a
proportional fallback for the macOS-only Menlo family. A terminal family that
isn't installed, or whose printable ASCII characters don't all advance alike
(within 0.01 px), is replaced by fontconfig's `monospace`, asked only then,
and else by the first installed of a short list of monospaced families: GPUI
would otherwise draw it in a proportional interface font. Graphical Ubuntu CI checks
ASCII font metrics (`linux_terminal_font_has_uniform_ascii_cells`), launches
the real window with a terminal fixture on a private X11 desktop
(`scripts/test-linux-desktop.py`) verifying decoration hints and clean close
while retaining a screenshot, and runs `scripts/test-linux-documents.py` across
four zoom and DPI pairs (`100/96`, `150/96`, `100/144`, `100/192`) to verify
Document rendering, WebRTC and network isolation, WebKit process sandboxing,
and (at `100/96`) file-chooser, navigation and popup denial, fail-closed
sandbox-override refusal, and that an Escape that ends a word of ibus leaves the
Document open; this does not establish WSLg hardware compatibility.

Build-only `cargo-about` 0.9.2 (MIT OR Apache-2.0) generates Rust dependency
notices. Packaging checks downloaded notices for uucode, Unicode, Hoehrmann,
simdutf and Highway against the hashes in `packaging/native-licenses.json`.
Ghostty's licence comes from the prepared source, the X11 color table notice
from `packaging/extra-notices.txt` and the Zig and musl notices from the
installed Zig toolchain. The notices of tmux and its libraries come from the
sources it was built from. The package retains Lucide's ISC notice and SQLite's
public-domain dedication.
The manual package workflow (`.github/workflows/packages.yml`) leaves
`upload_artifacts` off by default; when enabled, it uploads archives with
`actions/upload-artifact` v7.0.0 (MIT) and runs a separate `attest` job using
`actions/download-artifact` v8.0.2 (MIT) and `actions/attest-build-provenance`
v4.2.2 (MIT), all pinned to full commits, to attest `dist/*.tar.gz`. It does
not publish releases.

### Agent Interface Core from its signed release

Once the app is in place, the installer installs Agent Interface Core from its own
releases in this repository: `core-latest` holds only the current
version's `agent-interface-core-release-manifest` and its minisign signature, and
`core-vX.Y.Z` holds that version's archives. The shell downloads only
these fixed `releases/download/...` URLs, with curl, and makes no API calls.
Every check is made by the new app binary's `core-install` commands, in
the `install` crate, through `release`: Agent Interface Core's `agent-interface-core-release`
crate, vendored from `crates/release` at commit `116f1551` (MIT) with only
its manifest changed.

1. `check` refuses when the build has no release key or an unmanaged
   installation is in the way, before anything is downloaded. It takes the
   target, like the other two, because the target decides the layout below.
2. `verify-manifest` verifies the manifest's signature against the release key
   built into the app, refuses a version older than the installed one or
   than `MINIMUM_CORE`, the lowest Agent Interface Core the app works with,
   which the app passes to these commands (the same rule, by full
   semantic-version precedence, that it applies to a running service; the
   `install` crate does not depend on `roster`, and its tests pass a minimum
   of their own), and prints the version and this target's archive name. Given
   the archive as well, it also checks the archive's SHA-256 and stages it
   where `install` would, with the checks `install` makes, then removes what
   it staged: in every layout the program must run where it is staged and
   report the release for `--version`, and on macOS the program must be placed
   in a folder that is this account's alone. The two files of `core-latest`
   are replaced one after the other, so a signature that does not hold, or a
   missing file, gets one more download five seconds later.
3. `install` verifies the manifest again, checks the archive's SHA-256 against
   it and puts Agent Interface Core in place, by the target's layout.

Every archive holds `LICENSE` and `THIRD-PARTY-NOTICES` at its top level, and
`install` refuses one without both. The texts go in Core's data folder
(`$AGENT_INTERFACE_CORE_DIR`, else `$XDG_DATA_HOME/agent-interface-core`, else
`~/.local/share/agent-interface-core`, each only when absolute) with mode 0644.
On a first installation, `install` refuses unmanaged `LICENSE` or
`THIRD-PARTY-NOTICES` collisions first, writes the ownership marker recording
the resolved data folder, and creates each text without clobbering existing
files (rolling back newly created texts and removing the marker only if cleanup
succeeds). On an owned upgrade, `install` replaces each text by a rename over
its earlier copy before updating the marker. The texts are never written inside
the bundle, whose signature would then no longer hold.

Every folder these commands write into is made if it is missing, and the
folder that holds it is synced, as is the folder above each one made with it,
so a new folder's entry is on disk before anything in it is. Inside the home
folder, every folder up to the home folder is synced, whoever made it: the
shell installer makes `~/Applications` and `~/.local/bin` before these
commands run. A folder that cannot be opened to sync it fails the command
before anything is replaced.

On Linux the desktop binary lives privately at
`~/.local/lib/agent-interface/bin/agent-interface-desktop` (launched by
absolute `Exec` from `io.github.eandualem.agent-interface.desktop`), so Core
exclusively owns `~/.local/bin/agent-interface`. On Linux the Core archive
holds exactly `agent-interface` and the two texts, as regular files. `install`
unpacks `agent-interface` into a new folder in `~/.local/bin` that only this
account can open (mode 0700), with mode 0600 until it is made 0755, runs it
there with `--version` and refuses it unless it reports the release's version,
then renames that same file over `~/.local/bin/agent-interface`, so nothing
partial, and no program that cannot run, is ever in place. The new program then
runs `agent-interface service restart --if-running`: the service that runs,
whoever started it, goes on with the new program, and a stopped one stays
stopped. The command's exit status 0 says that Core is installed. A service that
Core can't restart changes nothing about that: the version stands on stdout as
ever, and on stderr a sentence says that the service needs a look, in Core's own
words. Before anything is
made in it, `~/.local/bin` must belong to this account and not be writable by
other accounts; the same rule holds for `~/.local/bin`, `~/Applications`, and
`<Core folder>/bin` on macOS. Group write is refused on macOS and accepted on
Linux, by design: Linux's default per-account groups and umask 002 leave
`~/.local/bin` group writable when another tool creates it. That is safe
because a new program is always staged and run in a folder the installer
creates with mode 0700. An installed `~/.local/bin/agent-interface` is run for
its version only when this account owns it and neither its group nor other
accounts can write to it (the installer places it with mode 0755); otherwise
every command refuses with the same message. Each folder the installer makes,
and each folder `install.sh` makes for it (`~/Applications` and
`~/.local/bin`), gets mode 0755 narrowed by the umask, never with group or
other write, so the next run accepts it whatever the umask.

On macOS, a target ending in `-apple-darwin`, Agent Interface Core ships a
signed helper bundle (`Agent Interface Core.app/` with
`Contents/MacOS/AgentInterfaceCore`) alongside the root `agent-interface`
executable and the two texts. The helper bundle launches the CLI from
`<Core folder>/bin/agent-interface` so macOS keeps one named Local Network
permission across upgrades, and `~/.local/bin/agent-interface` is a symbolic
link to `<Core folder>/bin/agent-interface`. `install` accepts only the texts
and the root `agent-interface` as regular files, and folders and regular files
under `Agent Interface Core.app/`, each once and by a plain relative path, and
refuses links, other entry types, absolute paths, `.` or `..` components, and
anything else at the root. The archive must hold the root `agent-interface`,
an owner-executable `Contents/MacOS/AgentInterfaceCore`,
`Contents/Info.plist`, and `Contents/_CodeSignature/CodeResources`; bundle
paths are matched without regard to case. A Core folder that would put the
program on or under the link or the marker, inside the bundle or a
`.agent-interface-core.*` folder in `~/Applications`, or on a path with a line
break is refused before anything changes; the places are compared as the file
system resolves them, through links and `..`, and without regard to case. In
order, `install`:

1. takes an exclusive lock on `~/Applications` itself, making it with mode
   0755 when it is missing, and holds it until it ends; `verify-manifest`
   holds the same lock while it stages an archive;
2. checks that `~/Applications` is still the folder it locked and is owned by
   this account with no group or other write, then unpacks the bundle and
   root `agent-interface` into a private `.agent-interface-core.*` staging
   folder (mode 0700);
3. copies `agent-interface` to a temporary file in `<Core folder>/bin` (mode
   0755), verifies `<Core folder>/bin` ownership/permissions, runs it there
   with `--version` to confirm it reports the release's version, and opens the
   directories it will sync;
4. rechecks `~/Applications` is still the locked folder, places the ownership
   marker and licence texts (refusing unmanaged collisions and writing the
   marker first on an initial install, or replacing texts before updating the
   marker on an owned upgrade), and renames the staged CLI to
   `<Core folder>/bin/agent-interface`;
5. renames any previous bundle aside, renames the new `Agent Interface Core.app`
   into place (restoring the previous bundle if the rename fails), renames a
   new symbolic link over `~/.local/bin/agent-interface`, syncs the
   directories, and sweeps stale `.agent-interface-core.*` staging folders;
6. runs `agent-interface service restart --if-running`, as on Linux. A login
   service's entry stays as it is, running or stopped, with the `PATH` and the
   database server it was made with: its paths lead to the launcher and the
   program just put in place. One made without the bundle goes on running the
   program it names.

The release key's signature of the manifest is the root of trust. The archive
is trusted only through the digest the signed manifest names, and nothing in
the manifest is read before its signature holds. The key's public half is the
constant `RELEASE_KEY` in the `install` crate (key ID `7BE270324422E708`). A
build without it trusts no release: the commands change nothing, and the
installer says Agent Interface Core is not published yet.

The installer replaces `~/.local/bin/agent-interface` only while its marker
`~/.local/bin/.agent-interface-core` exists as a regular file starting with
`agent-interface core 1`, the version placed, and the resolved `share` data
folder path (without line breaks), owned by this account with no group or other
write. On macOS the marker also records the link, bundle, and program paths,
and the installer owns them only while the link (if present) points to
`<Core folder>/bin/agent-interface` and the bundle (if present) is a directory.
An unmanaged program, link, bundle, or first-install licence file (or a changed
or redirected `share` folder) leaves it untouched and refuses the Core install
with exit status 4 (`status::EXISTING`) while keeping the desktop app
installed. `--archive` installs only the given app archive, offline, and skips
Agent Interface Core.


### Retained Sheets

`agent-interface-roster::sheets` owns the typed workbook protocol and bounded local
transport through the existing authenticated private Unix socket. Stable workbook,
revision, tab, row and column identifiers are validated before constructing URLs.
Reads pin one immutable revision and never combine pages from different revisions.
Range and metadata response-size refusals reduce page size without changing the
revision or discovery/history cursor. Other failures do not trigger automatic retries.
Agent Interface Core owns canonical data, calculated results, engine versions, storage
admission and atomic updates. The app does not calculate formulas.

An explicitly bound Sheets client retains its verified profile identity and
connection through pagination, range reads, exports and feedback. Prepared
feedback retains that client for exact retries; another profile cannot submit
them. Binding refusals preserve drafts.

`desktop::views::sheets` supplies a read-only native GPUI grid beside Documents
in the workspace pane bar. Agents manage workbook creation, cell and structural
edits, saved views and imports through Agent Interface Core. The native UI exposes inspection,
selection, history, copying values, export and contextual feedback. Virtualized rows
and bounded column pages limit rendering work. Labels retain canonical A1 coordinates
under saved sort/filter views. The list reads up to 20 metadata pages, rejects
cursor cycles, and lists the newest writing first unless a column is sorted. It has no separate page controls. Grid navigation appears only when more
rows or columns exist. Copy uses selected cells or the displayed range; the label
states its scope. Export uses an occluding deferred menu above the grid.
No spreadsheet widget or formula engine is added. An explicitly bound Reports
pane opens Sheets with the same verified connection. List refreshes, navigation,
exports and prepared feedback keep that original source and connection.
The shelf reads all pages on `sheets.changed`. Returning from a workbook
also reads all pages, covering changes received before that read began.
When polling, it reads its first page every three seconds and
reads the whole list again when that page's workbooks or revisions differ
from what it shows, since Agent Interface Core lists the most recently changed first, and
at least once a minute, so a change that moves nothing on the first page,
such as an author's new name, still shows. The
check reads the whole list only if the list is still shown and visible. Pinned
workbooks preview their first tab's first rows from one bounded range read,
kept until the workbook changes. A pin
for a workbook the list does not list is kept but not drawn, since a list read
that began before the workbook existed does not prove it is gone.
Read markers and retained workbook conversations include the profile and machine IDs. Workspace routing supplies the verified connection when a profile workspace opens.

Sheets shows the same `desktop::views::conversation::Conversation` entity as the
record readers, beside the grid, with its native text field, draft preservation,
focus restoration, delivery states and thread. A record's conversation sends
through `roster::conversations` (falling back to `roster::feedback` when
Agent Interface Core keeps no conversation for the record) and restores focus to its web
surface on close. A workbook's conversation is Core's stored one
(`/api/conversations/sheet/{sheet_id}`): Sheets supplies the workbook's author
and, as each message's anchor, the displayed revision with the selected cells
by stable tab, row and column identity and their label. More than 100 cells
hold Send with a note instead of cutting the selection. Only the open
workbook's conversation, shown, reads Core. Every Core the app accepts keeps
sheet conversations, so a message is sent only once Core has answered for the
workbook's; nothing waits on that answer or reroutes. Feedback an earlier app
version sent with an unknown outcome is the one owner-delivered message left:
Sheets restores it, receives its retry as an event, sends the saved request to
the provider's feedback endpoint and reports the outcome back, and it holds the
composer until it is resolved, so it is neither lost nor sent both ways. Navigation cannot move
a draft to another revision.

A prepared feedback request retains exact bytes and its retry key after an uncertain
response. The composer freezes while that request is unresolved and offers a retry of
the same operation. A request conflict clears the pending feedback and unlocks
the workbook. Editing and sending the message again uses a new request ID and
the current selection. Accepted feedback retains its receipt and distinguishes delivery
states without claiming an agent answer. No agent workflow or service is started by
the view. The typed adapter exposes only reads, export and feedback submission;
agents change workbooks through Agent Interface Core.

JSON/XLSX exports preserve supported workbook features; CSV/TSV export one tab as
values. Export warnings are bounded and displayed; malformed diagnostics fail
visibly. The first integration does not claim full Excel formula compatibility,
Google account integration, macros, network formulas, charts, pivots or live keystroke
coediting. The provider isolates calculation in a bounded worker; macOS resident
memory monitoring can overshoot between samples and is not a hard allocation sandbox.

### Videos

The app plays MP4 and nothing else: agents can produce MP4, so other formats are
out of scope. It plays them on macOS, and on Linux with WebKitGTK 2.54.5 or later:
the player of an earlier one takes no scheme of an app's. The app asks for the
version and not for the distribution, before it makes a page or reads a byte, and
says which one it found. The list and the stills are there with any.

`agent-interface-roster::videos` reads the videos agents made through the same
authenticated private Unix socket. Agent Interface Core keeps the files and
their metadata; the app stores neither. A page holds up to 200 records, each
the latest version of its video, and names the place the next one starts at.
The client refuses a page with more records than it asked for, an invalid
record, or a next place that would repeat the request. A still is read with
`If-Match` on its digest and is at most 10 MiB. Every read takes a cancel
handle. `videos::Source` is the trait the list reads through, so the benchmark
can put invented videos in the client's place.

A video's file is read by ranges through `roster::media`, with `If-Match` on its
digest. Each read there is a connection of its own, and a web view asks for a
video in hundreds of ranges of some kilobytes. Each connection also waits for its
first byte, which takes a tenth of a second and more on a slow way to the machine
that has the file. `media::Blocks` therefore has a thread of its own read the file
ahead of what was asked for last, and answers those ranges out of blocks of 1 MiB:

- One read brings up to 16 blocks, each given as soon as it is whole, so the wait
  is paid once for all of them and a first picture needs no more than one. The next
  read begins once fewer than eight are left. An ask for a block that is not there,
  and that the read does not bring among its next four, ends it, and a new one begins
  there. An ask for one that is there ends none, as a player can look at two places by
  turns.
- The 32 blocks that came or were used last are kept: up to 32 MiB of memory for the
  video that plays, beside the block that is being read and the answer that is being
  given. Up to 16 MiB can be read that nobody looks at, twice that after a jump back
  to a block that is kept. Nothing is read before the first range is asked for. A
  range over more than four blocks gets the bytes in its first four.
- A read that breaks off goes on a second later at the block that was missing; while
  eight are left it waits, as the next read does. If a second try brings no block
  either, or the file is gone, changed or refused, that is an error for who waits for
  a missing block, and for nobody while the blocks asked for are there. Who asks for
  one later has it tried again.

`desktop::views::videos` lists them, as a section of the workspace pane beside
Documents, Sheets and Code (`Feed::Videos`). The list is read again each time it
is shown, and as soon as Core announces a new or corrected video on its push
stream (`videos.changed`). `videos::news` follows that stream, once for each
connection and only while a list of its videos or an open one is on screen in any
window. With
a Core that refuses the stream, the list is read only when it is shown. It is
built for a very large number:

- Core orders by newest, oldest or title and filters by author and search, over
  all videos. The list holds the pages read so far and reads the next one, one
  at a time, once a card within half a page of the last record is built. A new
  search, author or order cancels the running read; the old cards stay for up
  to 150 ms so that a quick answer replaces them without a blank list.
- Switching to another section cancels page, author and still reads and
  releases the cached pictures. The list keeps its order and, for an
  unfiltered page, its cards and scroll position. It drops filtered cards
  immediately, even while a cleared search awaits its answer. In that
  case the first draw on return asks for the unfiltered page.
- After a change is reported, or the connection came back, the list reads its
  first page again, but only at its top, and then starts anew from it. Further
  down nothing moves under the person. A video that comes again on a later
  page, because it got a new version in between, is skipped, so each is listed
  once.
- A Core without videos answers the first page with 404. The list says that
  videos need a newer Core. That page, or a first page that failed, is read
  again in the same way, once for each report.
- A page refused because the profile's home is away (`videos::Error::HomeAway`)
  leaves the list as it is, without an error: the profile's line says why. It is
  asked for again once the pane's `LiveAgents` hear that the home is back, or the
  stream reports a change. A video opened then says that it can't be shown.
- `listing::long` lays out any number of cards under their headings. A card's
  height follows from its width, so the page knows its own height and what is
  in sight without building anything. It builds the cards in sight, those half
  a screen above and below, and the keyboard's card. When the width changes,
  the first card in sight keeps its place. Its input is `listing::Groups`, the
  number of cards under each heading.
- Only cards in or near sight read their stills, four at once. A still is
  decoded to the size its card shows, in steps of 128 pixels. A read is
  cancelled when its card leaves and counts among the four until its thread
  ends, since nothing stops a decode that runs. A still that cannot be read
  again larger keeps the image it has. The cache is trimmed to 64 MiB of pixels, the
  longest unseen first. That is a target and not a ceiling: stills in or near
  sight always stay. GPUI's atlas holds the drawn ones again on the graphics
  card.

A card opens its video in the list's place, and a card in a Document in the
Document's. Only the list starts it and gives it the keyboard. A pane has one `Videos` for both, which reads
no list until that is first drawn. `ViewPane::show_video` opens one version of a
video by its two IDs, or its latest, as a card of the list does. It has the
player and the keyboard from the press on, while its record is read
(`videos::Source::version`); found while its pane is away, it waits there, paused.
`videos::player` holds the video:

- At most one video plays in the whole app, over all panes and windows. Opening
  one claims that place before Core is asked for anything and ends the one
  before, whose pane is back at its list or Document. What isn't `video/mp4` is refused
  before.
- `videos::asking` holds the conversations about videos, one for each `video_id`,
  as Core keeps them. Every Core that has videos keeps these too, so no capability
  is read for them. The one about the open video reads Core; closing the video lets
  it rest with its draft. A message names the version that is open and the moment
  at which writing began, which `conversation::video` asks for as the first letter
  comes and keeps with the draft, as code keeps its place. A press on a message's
  moment has the video stand there, paused (in a conversation that a link in
  Interactions opened, without a video, it is a plain label); for another version `Videos::look_for`
  reads its record first, and the conversation stays meanwhile. While its
  panel is open and another pane takes the player, the video ends but the
  conversation stays. A panel over the video is cut out of the page, as over a
  Document's. The pane asks these conversations, like those about code, before it
  is closed or let go of.
- `videos::versions` has the versions in the bar. Its menu reads the history a page
  at a time (`videos::Source::versions`). While a video is open in a pane that can be
  seen it follows `videos::news` too, also over a Document, where no list does, and
  reads the latest version at first and with each word. A newer one is only offered.
  The open menu is cut out of the page together with a panel over it.
- One thread looks for the file and reads the ranges the page asks for. Each
  opening has a channel of its own, on which that thread and the page tell what
  happened. The channel goes with the player, so a late answer reaches nobody.
  There is one way out, `Videos::end`: back, Escape, another video, an error of
  Core, a page that fails. It stops the read under way and frees the web view and
  the blocks; the list stands there again, or why the video could not be played.
- `player::page` is a system web view with one `<video>` and WebKit's own
  controls. Its scheme `clip` serves the page and the file. The view is configured
  as a Document's and its policy allows that file alone. The page's script is
  `assets/video/player.js`, which can say six words to the app. One is the time
  the video stands at, a few times a second while it plays: the player keeps
  it and draws nothing for it. The app can have the video stand paused at a
  time, once the page is ready.
- `page::macos` answers a range with the range the blocks gave. A request without
  one gets the whole file or is refused, never a part that looks like the whole.
- `page::linux` answers with a stream of all that was asked for, since WebKitGTK
  takes the length of an answer for the length of the file. A stream is a pipe that
  a thread keeps full, a mebibyte at a time, straight from the thread that reads.
  GLib reads a pipe as soon as something is in it; any other stream it would read
  8 KiB for each turn of our 16 ms loop. WebKit closes a request it has
  enough of, which closes the pipe and ends its thread.
- The page asks WebKitGTK for the metadata alone, before it names the file, and
  starts the video only once that is there. Otherwise WebKitGTK keeps the whole file
  in shared memory. `assets/video/linux.js` also tells the app that the system
  has no decoder for H.264, and how long WebKitGTK takes the video to be. It
  misreads some files, a fragmented MP4 for one, which then can't be moved through
  and stop on the way. A length more than a second away from Core's is therefore
  refused with a sentence.
- The page is placed by `web_placing`, as a Document's is. While a page fills
  the screen, WebKit has its view in a window of its own. `Placing::away` tells
  that by the window the view is in, and until it is back nothing places, cuts,
  hides or focuses it. That also holds for a video a Document plays. The
  player's page says so too, so that the part cut out and the round corners come
  off the view before.
- What the person puts away pauses: a pane that leaves the layout, whose page is
  parked too, and a minimised window. GPUI tells one `Hidden` for a minimised
  window and a covered one, so the player asks the window itself. Before the video
  has a page it can't, and either way it won't start by itself. A video in a
  covered window plays on, to be listened to. Another section ends it, and so
  does closing its pane, also in another window of the library while its own is
  covered: a hidden window lets go of closed panes only at its next draw, so
  `Browser::end_closed_videos` looks for them when a layout arrives. On Linux
  the player cannot distinguish a minimised window from a covered one, so
  a video in either plays on. The player's
  Linux script reports `play`, `pause` and `ended` over that opening's channel.
  From `play` through buffering, GTK keeps feeding the stream at the foreground
  pace. A pause or end releases it. An error or close removes the page and
  its playback state together. Documents have no such message.
- On Linux the video doesn't fill the screen: WebKitGTK has that switched off, as in
  a Document. Until it is pressed, its page leaves every key to the app, as a
  Document's does; pressed, it hands on the app's shortcuts (`linux_shortcut`) and
  says itself when Escape is to leave the video.

Each read runs on a thread of its own and a still is decoded there, so a Core
that hangs holds neither the interface nor the workers other views share.
Closing the list cancels every read and lets go of every still.
`crates/app/examples/videos-list.rs` measures building and painting a frame
with 1,000 to 50,000 videos and draws pictures of the list.

### Code

`crates/code` (`agent-interface-code`) owns safe read-only Git execution,
per-job deadlines and cancellation (`Until`), checkout discovery (`place`),
repository and worktree reads (`repository`), bounded worktree change reads
(`changes`), tree walking (`tree`), and the last-known snapshot schema
(`known`), with no GPUI dependency. Git runs with `--no-ext-diff`,
`--no-textconv`, `core.fsmonitor=false`, `GIT_OPTIONAL_LOCKS=0`,
`diff.autoRefreshIndex=false` (a diff would otherwise rewrite the index after a
file was only touched; such a file is left out because Git counts no lines of
it or, if it is binary, because its hash is the base's), no global or
system configuration (with one exception: `global_excludes_file` reads the
person's `core.excludesFile` once from outside any repository and passes only
that path on to untracked-file reads when a repository defines none of its
own), no network (`GIT_NO_LAZY_FETCH=1`, `GIT_ALLOW_PROTOCOL=`,
`protocol.allow=never`), and `GIT_WORK_TREE` set to the worktree (without
`GIT_DIR`, preserving Git's ownership checks).

A diff of the working tree runs the repository's filters, which are commands, if
its configuration names any. So Git never sees that configuration there.
`worktree_config` first reads the few settings that change the answer
(`ASKED` in `git.rs`: line ends, file modes, links, which signs of a change count,
sparse checkouts, renames, drivers that count as binary). `OwnConfig` then makes a
private folder for this one diff, with the version of the repository's format and a
link to `info/attributes`, and hands it to Git as `GIT_COMMON_DIR`, with the
repository's objects as `GIT_OBJECT_DIRECTORY`. The settings go along in the
environment. Git finds the worktree's own folder and its index by itself and still
checks whose they are. What somebody writes into the configuration meanwhile, there or in
`config.worktree`, is not read. The app keeps these folders in `git/` beside its
settings; each is deleted after its diff. If a setting cannot be read, there is no
diff. `diff.orderFile` is left out: it changes only the order of the list.

`watch::Watch` says what changed on disk in one worktree while it is open, and
nothing else: it reads no file and no difference. Each call names files and
folders (a folder stands for everything in it), says whether Git's own records
changed (`git`: a commit, a branch, the index or the rules on what is ignored)
or that track was lost (`all`). The first call comes when all of the worktree
is watched; from then on each change is followed by a call that comes after it, so
a read begun on that call sees it. Calls are at least 40 ms apart, the first
follows 40 ms after the change, and changes without a pause do not hold them
back. A paused `Watch` calls nobody and tells what it missed when it goes on.
Where `complete()` is false (the first look has not ended, the system watches
no more, or the worktree is gone) the caller has to look by itself; going on
after a pause tries again. What is still to be told and still to be asked of Git
is kept on one desk for each watch (`watch/desk.rs`), and which of Git's own
files count is in `watch/records.rs`, the same for both systems.

On Linux (`watch/linux.rs`) the kernel reports through `inotify(7)`. All
watches of the process share one instance and one thread that reads it, since a
person has as few as 128 instances for all programs, and a folder in two
watches counts once. At most a quarter of the folders the system allows, and
never more than 32,768, are watched. Each `Watch` has a thread of its own that
asks Git (`watch/linux/cover.rs`), so a slow answer holds up no other: folders
that hold a file Git lists are watched, `check-ignore` is asked about the
others and about each changed file not seen before, and its answers are kept
until the rules or the index change, or another folder takes the place of one
above the file. What is tracked counts whatever the rules
say, so the names of all tracked files are kept as long; they take as many
bytes as their paths have together. So an ignored folder has no watch and an
ignored file wakes nobody. A folder is watched before it is listed, and the
call that ends a pass names each new folder, because a file may have been
written there before. One that may not be read is passed over, and watched when
its permissions change. Of a repository inside the worktree only its folder is
watched, for whether it stays one. Of Git's own folders those are watched that
hold what `repository::stamp` looks at, the index, `info/exclude`, and the
`HEAD`, its log and the index of each submodule. Not
noticed are writes through a memory map, changes made by another machine on a
network folder, a changed `core.excludesFile`, and a commit in a submodule whose
`.git` is a folder of its own or that stands in another submodule. `cargo run
--release -p agent-interface-code --example watch_bench` measures it on 50,000
files.

On macOS each watch has one FSEvents stream over the whole worktree, and over
Git's folders where they lie elsewhere. `native-fs`'s `fsevents::Stream` names
the files and folders that changed below its roots, says when changes were lost
or a root was replaced, and reads no file; `watch/mac.rs` puts it under
`watch/whole.rs`, which knows nothing of macOS, so that its tests run on Linux
too with a stream in the test's hand. Its parts:

- `whole/ear.rs` hears the stream, on a thread of the system. It drops what lies
  in an ignored folder or in another repository and notes the rest, with no look
  at the disk or at Git. A loss or a replaced root is noted before anything is
  dropped.
- `whole/teller.rs` is a thread that lets what was noted gather for 40 ms and
  tells it. A name Git was asked about before is told without Git, so a slow
  answer holds up only names that are new.
- `whole/judge.rs` asks Git, on a thread of its own, which names count and which
  folders are left out: ignored ones that hold nothing tracked. Of a new folder
  only the outermost is asked about and told. While the rules or the index
  change, the folders left out so far stay so until Git has answered, and one
  that is ignored no more is then named whole. The list of all of them, for which
  Git walks the worktree, is asked for only at a start and when the rules change.
- `whole/system.rs` holds the stream. The system leaves out eight folders at
  most: Git's `objects`, then the ignored ones nearest to the top, such as
  `target/`; the ear drops what is below the others. A folder keeps its place
  while it is gone, so a clean and a new build cost nothing. Another set needs
  another stream, which has not heard what was written just before it began: the
  new one starts, the old one ends, everything is asked anew, and then one `all`
  is told.
  As each brings an `all`, one that only leaves out more folders starts once a
  minute at most; one that has to hear a folder ignored no more starts at once.
  If the system refuses the first kind, the stream that runs stays, as the ear
  drops the rest. If it refuses the second, one that leaves out nothing but
  Git's `objects` is tried, and only if that is refused too is the watch no
  longer complete.

A loss is one `all`, with everything asked anew. When a root is moved or replaced
the watch is not complete until a new stream runs and all was gone through again,
which ends with one `all`; if the worktree is gone, `all` is told once and the
next activation tries again. The same holds where no stream can start, and
`refused()` says why. At most 16 worktrees are watched at a time. A paused watch
goes on listening and keeps up to 4,096 names, past which it tells `all`. What a
program writes to a file it keeps open is told only once the file is closed: seen
on a Mac (macOS 27.3), 53 ms after it was closed, and so it stands in Apple's
kernel source. So on a Mac the app also reads an old worktree again when it is
shown. A name with `é` is told as the disk has it, with the `é` as one character
or as two. Git, as it is set up on a Mac, names it with one either way, so an open
file whose name has two on the disk follows only after the next read of the
changes; this last is read in the code, not seen. Not noticed, as on Linux, are
another machine's writes on a network folder and a changed `core.excludesFile`. A
pull request runs no tests on a Mac, so `python3 scripts/watch_on_mac.py` runs
those that need one, and measures the watch in a process of its own (`watch_bench
--mac-run`): the time from each kind of change to its call, what an ignored build
costs, and what Apple's documentation leaves open. It ends by itself within five
minutes after the build.

It gave these numbers on one Mac (Apple silicon, macOS 27.3), in a worktree of
10,000 tracked files in 200 folders. Times are medians of 3 to 10 turns, from the
end of a change to the watch's call; reading and drawing come on top. With the
Mac quiet an edit took 49 ms if Git was asked about the file before, else 74 ms;
`git add` 44 ms and `git commit` 39 ms, each with one run of Git and no `all`; a
file in a folder just deleted and made again 58 to 65 ms, and with every core
busy 85 to 110 ms. While a build wrote into `target/` an edit took 66 ms. 5,000
files written into `target/`, and two idle seconds, cost 0.0 ms of processor time
and no run of Git. The process, which does nothing but watch, held 3 MB.

The library `notify` 9.0.1 (CC0-1.0) was tried beside it
and not taken. Neither missed a change, and neither was steadily told sooner. On
one Mac (Apple M5, macOS 27.3), each alone, `Stream` took 107 ms of processor
time for a checkout of 11,000 files and `notify` 184 ms, and for 1,000 ignored
files 7.0 ms against 13.4 ms. With their folder left out by the system, which
`notify` does not offer, it was 0.08 ms.

`turn::Turn` says when something is to be read again, for one kind of read. It
starts nothing and asks no clock. A read has seen every change up to the time
it began, wherever it ran, so changes that come while one runs ask for exactly
one more. After a read through Git there is a pause of twice its length, and of
200 ms at least; the first change after a quiet time is read at once.

`matcher::Matcher` says which lines of a text hold what a person looks for:
plain text or a regular expression, with or without regard to capital letters,
and only as a whole word if asked. It is made for the search in the open file
and the one in all files, so that both find the same. It looks at one line at
a time and without its ending, so no expression reaches over a line. An
expression can read a long line to its end for each find, so the `Until` is
looked at after each of them; one find alone cannot be broken off. A byte order
mark counts as the first character of its line, so `^using` does not find the
first line of a file that begins with one.

The bar that finds text in the open file (`views/code/find.rs`) looks for plain text
with it, without regard to capitals. Each letter and each step looks through the whole
text anew, on a thread of its own and not in the window's, and keeps nothing but the
count and the place it leads to, as a letter can stand in a text millions of times. The text is the one on screen with what is unsaved in it, known by its version: if
it is another one when the answer comes, it is looked through again, and a count is shown
only for the text that it was made in. A step waits for the one before it; another text
ends the search under way, and so does what the person does in the code meanwhile
(`Surface::touched`). `Surface::show_found` then selects the place.
From then on each frame has it in sight, sideways too, and opens the fold that hides it,
until the person scrolls or does something else. What was to lead them to a change or a
line once the changes are known is dropped as they begin to look (`File::stay_here`). So it stays where the changes come to be
known only later, or the file is compared with another base: the new view takes the
selection over. Lines that were taken out are
of the base text and are not searched. The bar goes with the file it was opened over.

`search::search` looks with it in many files of a worktree. The caller names
them from the tree it already has (`FileTree::files`), so a search starts no
Git process and looks in no ignored file; what is marked deleted is not among
them, as it can still be on disk and ignored. At most four threads, there only
while it runs, read the files side by side; a file's lines are handed out in
the order the files were named, so what is on screen only grows at its end. A
file is opened by `changes::open_inside_worktree`, folder by folder and never
through a link, also when another program puts one there meanwhile, and is
text by the same measure as in the open file (`code-text`'s `reading`); larger
than `git::BIG` it is left out. A search gives at most 10,000 lines and says
when there are more, shortens a long line to the part around its first mark,
and is cancelled through its `Until`, which is looked at before each file, for
each MB and after each find. `cargo run --release -p agent-interface-code
--example search_bench` measures it on 50,000 files.

`finder::rank` says which of many names or paths a person means by a few
letters, the best first. What is typed is parted at every space and `/`, and
each part has to be in the text, capital or small, so a folder between two
others can be left out. A part counts most at the start of the file's name,
then at the start of a word in it, then elsewhere in it, and after that in the
same three steps for the whole path. The steps of all parts are added up, and a
text typed in full comes before all others. Of equally good ones those come
first whose whole name was typed, with or without its ending, then those in
fewer folders, since the tree lists a folder's files after its folders, and then
it is the order given. `desktop::jump` gives it each of its groups alone, in the
order the group has with nothing typed. An agent is `machine/name` there and
Access is `Browsers/Access`, so both words find it and the name counts first. No
view goes to a file with it yet. `cargo run --release -p agent-interface-code
--example finder_bench` compares it with what Jump did before: by twenty
searches, by every file of this repository typed in three ways, and among up to
200,000 paths. The library `frizbee` 0.13.0 (MIT) was tried there too and not
taken: it forgives `shorcuts` and finds New workspace by `new ws`, but its
letters may stand apart, so `set` put four others before Settings in Jump, and
with a folder left out the file came first less often. Among 200,000 paths `rank`
takes a median of 12 to 31 ms, so a list that long has to be ranked off the
interface thread.

`desktop::views::code` builds the Code section beside Documents and Sheets in
the workspace pane bar using the shared `desktop::views::listing` chrome. One
`Repositories` GPUI entity per profile (held strongly in a global map keyed by
`seen::origin_key`) is shared by every Code pane on that profile: a second pane
joins a scan that is already running when it brings no new folders (otherwise a
new scan replaces it); once a scan finishes, unchanged repositories start no
Git and a worktree is read again only when its last read is older than 30 s,
counted from when its repository was looked at, as its changes are read against that,
while a repository whose stamp changed has its worktrees read again at once.
Reopening the section draws immediately from cached state. Background worker threads (up to four concurrent workers per scan,
repositories first and then worktrees newest commit first) discover checkouts
across the union of local agents' folders (`runs_here`) and open workspace
panes' folders, canonicalize paths, and run Git off the UI thread. The UI
thread never runs Git, `stat`, file reads, JSON decoding, or path
canonicalization. Scans run only when a Code pane is shown or woken, or when an
agent's folder changes (a terminal that moves to another folder is seen the
next time Code is shown)—never on a polling timer. Answers stream back over a
single channel coalesced at most every 50 ms, and `listing::Entry` rows and
worktree tags are rebuilt only when repository or agent data changes. A swarm's
agent goes there by the first standing agent above it (`LiveAgents::local_agents`,
up `superior`), and by no name when the roster does not say who that is; its
folder is scanned as any other. A worktree in which only a swarm's agents work
(`is_swarms`) has no tag on its repository's row, and a click on that row opens
it only when it was the last one open or there is no other
(`newest_worktree_top`).

The last-known repository list is persisted per profile in `code.json` beside
`settings.toml` (`seen::load_beside_settings` / `seen::save_beside_settings`),
read on a worker thread so the list draws immediately before any Git process
runs. Repositories whose read fails keep their row and last-known counts with
the error shown in the muted line, and absent repositories are pruned and saved
only once the profile's local agent roster has been observed. Worktree change
counts not yet read stay blank rather than showing zeros.

Opening a repository (`desktop::views::code`, split across `repositories`,
`list`, `open`, `workers`, `watch`, `bar`, `files`, `file`, `next_file`, `reading`,
and `surface`) is state of the pane, with a memory per repository (the worktree last
open) and per worktree (mode, file, line, open folders). The pane shows what
`Repositories` holds: only the store decides which answer is newer, by one number
shared by all reads and by the repository the changes were read against
(`accept_worktree_answer`).
Scan and pane both deliver an `Arc<WorktreeRead>`, the changes with the rows of
Changed already built on the worker. The pane has two worktree jobs, both
cancelled when it switches, goes back or closes. The read job renews a stale
worktree and puts its answer into the store. The tree job
(`tree::read_with_extra`, so that deleted paths stand too) belongs to one
`WorktreeRead` and is started only by `sync_from_repos`. It goes to its end, and
its tree is shown also when the store has moved on, or steady writes would keep
every tree from the screen. It has the marks of its own changes: with newer ones a
path that was put back as deleted could stand there as a file. What is decided
beside it goes by the newest changes. The first tree applied settles which file is
chosen, unless the person has chosen one or types in the one shown. Whether the
open file is still there is said by the disk (`desktop::views::code::reading`),
never by a tree.
Both file-column lists draw only the rows in sight, inside `scrolls_y`
rather than `uniform_list`, so that `row_text` registers before
`Selection::finish`; a selection goes when its rows scroll away.
Before other rows come into the list on screen, `desktop::views::code::first_row`
takes the first one in sight that is still among them and scrolls so that it
stays where it is. If none that was in sight is left, the next one below comes to
the top. A column at its very top stays there, so that new rows are seen, and All
files begins at the top when it shows because nothing is changed any more.

`Code::files_away` says that the person put the column away, for the pane and
whatever is open in it, until the pane closes. Under `list_slim` it does not count:
there `Code::files_over` says that the column lies over the code
(`desktop::views::code::narrow`), which keeps its bounds, so that no line is broken
anew. It is off at the start, and goes with a chosen file, Escape, a press beside the
column, the list, another section and a pane that gets wide. `Code::shows_files` alone
says whether the column is drawn: with no file open there would be nothing to choose
one from, so then it is there all the same, beside the code. Escape closes the menu of
the bar, else the column (`Code::close_top`), and one of them only while it is held. It
does so before the text hears the key, so a caret stays where it is.
How far down the column is belongs to `Opened`, so it comes back where it was, and
steps to another file scroll it also while it is away. The bar names the worktree and
the open file meanwhile (`reader_bar::Reader::names`, made in `code::bar::names`), and
lists the worktrees under the first and the changed files under the second, of which
it draws those in sight (`code::bar::menu`, one menu of the bar at a time). The rows
are those of the column, but their words are plain (`code::files::Words`): the pane
draws the bar before `Code` begins to count its selectable texts, and one more there
would clear what is selected in the file.

What is written in the open worktree is followed by `desktop::views::code::watch`.
A thread finds the worktree and has it watched (`watch::Watch`). If another
repository is in its folder by now, or nothing, that counts as a change of
everything, and the read that follows says that the worktree is gone. Each call comes
through the channel of the pane with the time of the call and a token of this
opening, and is dropped once another worktree is open. Whatever it names, the
changes are to be read again. The open file is read at once if it is named and
among the changes already; if not, it waits for them, since what it is compared
with is only known then and its view would be replaced twice. `Code::changes_due`
alone says whether the changes are read, and from when on. If something changed
that no read has seen, `turn::Turn` says when: one read at a time, with a pause
after each. A read of another pane or of a scan counts as well. If nothing
changed, a good read stays for as long as the watch is complete, however old it
is, and where it is not, and always on a Mac, for 30 s. That holds for the reads the pane itself
begins: the scan that showing a pane starts goes by age as before, also for the
worktree that is open. A read that fails while something is written
changes nothing on screen, and the next one decides; a second failure in a row is
shown. A pane that nobody can see reads nothing: the first call pauses its watch,
and what was told is kept until it is shown again.

`Opened::tree_due` alone says whether the tree under All files is read, and from
when on, with a `Turn` of its own. It is, when the changes name other files than
those it was read for (the base commit, or the path, old path or status of one of
them), when Git's own records changed or track was lost, and when a call names a
path that is not among the changes but in the tree, or any such path while a tree
is read: a file can come and go between two reads of the changes, and its row would
stay. A new file can also have been away for the tree alone. So it is read once more
if it lacks one that the changes name and a call named, during that read or after
it. If only the counts differ, `sync_from_repos` puts them on the tree that is
there. A tree waits for a read of the changes that runs, but not for them to be up
to date. Only the first one does not wait if the store has fresh changes from
elsewhere. One that fails while something is asked for is treated as a failed read
of the changes is; one that is shown is tried again with any new changes, and when
the pane is shown.

`desktop::views::code::reading` reads the open file and its base on a thread of
its own, and writes nothing. The file comes from the disk alone, after a check
that no component of its path is a link, up to 16 MiB: Git, asked
about a working file, could run the filters of the repository. The size is looked at
before (`git::BIG`), and by `code-text`'s `reading` (`MOST`) of the file it opened
and while it reads, as another program can replace the file or write on. Where the base
comes from is told by the `WorktreeRead` the pane has (`Base::of`): the file as
it was in the base commit (`agent_interface_code::blob::text_at`), under the
name it had there, nothing for a new file, and the text itself for one that has
not changed. Before there is a `WorktreeRead` nobody knows, and the text comes
alone. Of texts with the same bytes only the one already known is kept, so
versions tell what changed. Words in place of a text come with the reason, for
somebody who has typed in it.

Where most lines of the file end in CRLF and Git keeps LF for it, the base is given
CRLF once, as it is read (`agent_interface_code::endings`), and nothing after that
knows of it. `git ls-files --eol` says so, by the attributes and by what the index
and the disk hold, with the repository's `core.autocrlf` where the attributes say
nothing. For such a file the base is read and Git is asked at every reading, as each
of these can have changed; one without a CR costs no more than before. CRLF that a
later commit brought into the index is always shown, whatever the attribute. So more
is marked than `git diff` shows in such a file under `text` once it was written
since, and in the lines of a file with mixed endings that have the rarer kind. Less
is marked only in a file whose base has CRLF itself while Git keeps LF for it by
now, under `text`, `text=auto` or `core.autocrlf`.
`cat-file --filters` gives what Git would write and not what is there: with LF on the
disk in spite of `eol=crlf`, or with CRLF under `core.autocrlf=input`, every line
would differ.

`desktop::views::code::file` (`File`) holds what is open and decides what is on
screen. It knows no repository: `Code::sync_file` tells it the file, the base
and whether only the changes are wanted, and has it read again when
`Repositories` advances to a newer `WorktreeRead` (`!Arc::ptr_eq`) or the
person clicks the open file. One that the changes name as deleted is not read, so
that click has the changes read again. The file before stays on screen until the view of
the next one can draw its first frame, so nothing flashes. After 150 ms the
text is shown without marks if its base is still awaited, and "Reading…" if
there is no text either. A read belongs to one `Job`. Opening another file
drops it, which stops the thread, and no answer of it is taken after that. The
old view can still be seen then, but its steps count for nothing. The same file
is read once at a time (`turn::Turn`, without a pause), so steady writes keep no
text from the screen: a read goes to its end, and what changed meanwhile asks for
exactly one more. Only another base gives up the read that runs. When a read
fails and the file was written meanwhile, its text stays and the next read says
what is there; a second failure in a row is shown. The view that is there is asked
for a number before each read, and what the file holds goes to it with that
number (`Surface::news`), also if it is the text of the read before: one that
came while a save ran did not count. So a newer text goes into the same view. A
newer base or the first one makes a new view at the same line, or the same screen
line of it, and as far sideways, and all views of a pane
share one focus handle, so the keyboard stays in the code. Words stand in place
of what cannot be shown, and the line is kept until there is a text again. They
also stand in place of a view without one row (`Surface::is_blank`), as of an
emptied file under All files: that view stays, and Changed shows the lines taken
out again.

A step past the last change of a file, or back past its first one, goes to the
file beside it in the rows of Changed, also under All files and where words stand
in place of a text (`desktop::views::code::next_file`). It chooses that file as a
click does, gives it the keyboard and begins at its first change, or at the last
one after a step back. An open file that has not changed, or not any more, leads on
from where its row would be: the files Git tracks come first, then the new ones,
both by path. Where no file is open, a step leads to the first row, and one back to
the last. The files column scrolls to its row only if that is out of sight.
`Code::sync_file` names the file after the open one, so the name follows the
`WorktreeRead`.

`views/code/surface.rs` draws the text of one working file, whose text, rows and
reader's place `code-text` keeps. A frame is one element: it paints the screen
lines in the view, so its cost follows the height of the view and not the length
of the file. What the pointer is on, which change is read and whether the last
one was seen go by the same screen lines, and `Open::sight` finds them once. Row
edges are rounded to whole device pixels, and only the text scrolls sideways,
beside numbers and marks that stay. Where it can, the rows end above a strip for
the thumb, where a press selects nothing. A step of the wheel moves the place at
once and asks for a frame only when something moved.

Shaped text is kept between frames, by the bytes of a screen line and the piece
of it (at most a few frames' worth), so another width of the view never brings
back what was drawn for the last one. Under that it is kept by what it shows: its
text and colours. So an edit
has the lines in sight read again but shapes only those that look different, and
a line with the same text keeps the widths its pieces were found to have.
Long lines are cut into pieces. In plain ASCII the column says where a piece
stands, so only those in sight are shaped. In other text the widths of the
pieces before it say so, for the first 8 of a line, and an estimate past those.
Those with only Chinese, Japanese, Korean and ASCII characters are not shaped for
that while they are out of sight. On Linux they are cut into words as
`cosmic-text` does, which shapes each by itself, so every word is measured once
(`surface/widths.rs`) and a piece is as wide as its words together. macOS shapes a
line as a whole, and a character can come from the font of one before it there: a
sign is narrower behind a Korean syllable than alone. So each character is
measured instead, and a piece adds up only if all in it but ASCII come from the
same font alone. If not, it is still shaped, and so is one with Japanese kana
there. So are all with other characters.
A jump down far to the right, in lines of 1,500 different Chinese characters and
with 351 font faces, took 52 ms in the middle, and 112 ms when all those pieces
were shaped: in one process, on one of GitHub's Linux machines. That is no bound,
as over four runs there the same jump took 36 to 52 ms in the middle. In two of
those runs a jump sideways took 5 to 8 percent longer than it did then.
The font of the code has kerning off, so on Linux each character keeps its full
width: other fonts may move letters closer together that this one lacks, such as
Japanese kana. On macOS kana stand closer together all the same.
The changed words of a change in sight are found once and kept until the file
changes. Another theme throws all of it away. `surface/bench.rs` measures frames
with the system's own fonts, and `surface/pictures.rs` draws pictures to look at
on macOS.

What a read has found goes to `code-text`'s `unsaved`, which the view keeps in
`views/code/saving.rs`, and only a text that may be shown is prepared for that.
If something is typed until it is ready, it does not go in. The background
compares the text with another base, if one has come, prepares the newest text,
compares the text with its base and then looks for its longest line, and beside
that reads the colours, of the text before those of the base.
Each of the two does one job at a time. An answer carries the version of its
text and is dropped when that has changed: a comparison cannot be stopped, so
the next one waits for it, while colours stop at once. The first frame waits up
to 30 ms for the changes and the colours of both texts, and for the longest line
in a view that begins sideways, so most files come up once and as they stay, and
a long one shows its text first.

After an edit only the lines around it are compared, up to the unchanged ones on
both sides and before the next frame (`diff::follow`). More than 1,000 lines, or
64 KiB, stand as one change until the background has compared all.
`diff::put_back` gives the edit that puts the lines of the base back in the
place of one change, whole and with their endings. `follow` knows such an edit
by its bytes, and then compares nothing: this change goes and the others only
move, however long they are.

In Markdown and plain text, which `File` tells by the language and the name,
lines are broken to fit the view (`surface/wrap.rs`), unless the person has said
otherwise in the menu of the bar. There are two choices, one for prose and one for
all other files, kept in `File` until the pane closes; `File::wraps` says for a new
view which counts. `Surface::set_wrapped` changes a view that is there in place,
with its text, the steps of Undo and what is read at its top. Each frame first says
how many columns the pane has, and all that is looked for in it goes by the screen
lines that gives. How wide the characters are that another font draws is
measured in the background, in place of the longest line, and the first frame
waits for that in the same way. After it the screen lines are counted, for the
thumb alone. Such a view has no way sideways.

A selection is in one of the two texts and only what is copied is tinted: with
any line of the current text in it, folded ones too, it is of that text, and
only among removed lines is it of the base. It shapes nothing. The pointer is
followed on the window, so a release anywhere ends a drag. Held past an edge, it
scrolls with the next frame, which is asked for only while something still
moves, the view is drawn and its window is the active one.

Who only reads has no caret, so Space and the arrows scroll and a letter does
nothing, also right after some lines were selected to be copied. A caret
(`surface/caret.rs`) comes with a click that selects nothing, when the button is
released, or with Enter, and goes with Escape. Every press in a pane takes the
focus from the text, also one on a button that gives it back with the click, so
without the focus the caret stays where it is: it is not drawn, no key goes to
it, and what was composed is no longer marked. Once another file is opened, the
view that stays on screen until that one can be drawn has none any more. With a
caret the text takes its keys first (`surface/typing.rs`), and `Code` uses none
of those it leaves, which are for the input method. The letters of that come
through `surface/input.rs`, which finds a place counted in UTF-16 units without
reading what is before it. What is composed is put in as it changes, and all of
it is one step of Undo, which passes over what was given up again. Every change
of the person goes through `Surface::type_with`. The next frame has the caret in
sight: down by `Open::show_cursor`, by no more than that takes from less than a
view away, and sideways by the shaped text.

The commands for whole lines are `code-text`'s (`lines`), and one that has
nothing to do gives no edits: no step comes of it, and the file is not claimed.
A line that was cut as a whole is put in above another one, and not into it.
That it is one stands beside the text in the clipboard (`surface/typing.rs`), so
for other programs it is a text, and one from them goes in where the caret is.

A file without a letter has no view, as nothing is drawn of it. `File` keeps the
text that was read, and makes the view when somebody clicks on the words or
presses Enter (`File::type_in_empty`), but not on the words of the file before,
which stay until the next one is read. The view then has the file read once
more, as it was not there to be told of it. Without a caret, and with nothing
typed, it is blank, and the words are there again.

A row that stands for hidden lines says how many, and the innermost name that
goes on in the line after them. A click opens it. It is a click until the
pointer has moved 4 pixels, and from then on a drag that selects, also if it
comes back.

While the pointer is over a line of a change, `surface/back.rs` draws **Undo
change** at the first of its screen lines in sight. Two things are asked of the
pointer: over which change it is, by its height alone, which shows the button,
and whether it is on the button. On the button it is over the change that has
it, whatever line lies below, so that one of which hardly a pixel is in sight
keeps its button on the way there. A frame finds this in `Open::sight` like all
else, and only looks once for a change whether its lines in the base are text:
signs for broken bytes would not be the bytes there were. The button names its
change by the lines and by the versions of both texts, and a release where
either is another one does nothing. Whether it can be put back now is asked in
one place by the frame that draws the button and by the click
(`Surface::to_put_back`): not in the whole file, not in a new one, and not while
the text or another base waits to be compared. The pointer only goes by where
the button was drawn last. So a press on one that can do nothing any more is
still a press on it, and none on the text below. The click goes the way of a
letter, but for the caret: it claims the file, is one step of Undo
(`diff::put_back`) and settles. The line that was put back then stands where the
change stood. The next step, by F7 or the arrows, goes by the cursor, which
stands there and is moved along by what an agent writes, until the reader
scrolls or puts it elsewhere (`Stepped::Back`).

F7 and Shift-F7 put the next change, or the one before, three tenths down the
view and its lines at their start, and past the last or first one ask for another
file (`NextFile`, `PreviousFile`). Going back from within a long change leads to its start first.
The arrows in the bar (`desktop::views::code::bar`) make the same steps
(`File::step`) and give the file the keyboard. They are there while the changes have
rows, unless an error or a worktree that is gone stands in place of every file.
The reader is at the change last gone to until they scroll, and then at the last
one that starts in the upper four tenths of the view or above it. `Moved` says
which, after a frame in which that or the number of changes is another. `Seen`
comes once, when, in the view of its changes, the last row of the last one was
wholly in sight for 700 ms without a break. Scrolling it away or another last
change starts that again, and a view that is not drawn never says it. Once other
bytes come from the disk it has to be seen anew, and is told again.

Under the last change a row names the next file, with the lines added and removed
in it, once `Surface::set_next` has said which that is. It is no row of the text: it stands in the room that is there
anyway, scrolls with the code and only adds to how far a file scrolls that would
not show it otherwise. A click on it asks for `NextFile`. It is not there in the
whole file, nor before the first comparison.

`Surface::go_to_line` puts a line of the current text at the top of the view, and
`Surface::first_line` says which one is there, to come back to it in another view
of the file. This and `Surface::go_to_change` can be asked for right after the
file was opened: the last of them waits for the changes and the first frame.
`Surface::point_at` does as `Surface::go_to_line` for a line that somebody asked to see,
of either text, and opens the fold that hides it. One that is only come back to opens
none. It puts the line itself at the top, where `Surface::go_to_line` shows what was taken
out above the first one, and waits also while the text is compared with another base.

`Surface::set_mode` changes between the changes alone and the whole file. The
change last gone to, or else the line four tenths down the view, stays at its
height, and changing back at once leads to where the reader was.

`code-text`'s `write` saves the person's text. An agent can write the same file
at any moment and its tools would honour no lock, so the file is replaced only
if it still holds the text that was shown, from which the person's was made, and
whether it did is found out from the file that gave way:

1. The folder is opened below the worktree and the file in it, as for reading.
   Other bytes than those shown: nothing is written, and the new text comes back.
2. Refused are a text larger than what `reading` gives back, as the file could not be
   opened again, and a file with more than one name or one that is read-only for us.
3. A new file is made in the same folder, for nobody but us. A folder can hand
   an access list on to the files in it. On Linux that one is taken off and lets
   in nobody before. On macOS it counts at once, so if the old file has another
   one, or none, saving is refused before the text is written. Then the new file
   gets the text, the owner, group and attributes of the old one, its access
   list and last its mode, so that at no moment more people can read it than
   could read that one. List and mode are only given to it once the old file
   still has its owner, group and mode, and the same list before and after that
   look, so that all stood side by side: of two moments they could let in
   somebody whom the file let in at neither. That the system took a value says
   nothing, so all is read back, and what differs is refused by name, but for
   the marks that the system sets as it likes (`com.apple.provenance`,
   `com.apple.macl`, `security.*`). Then it is synced.
4. The folder is opened again. If it was moved meanwhile, nothing is exchanged.
5. The two files exchange their names in one step, and what came out is read. If
   it holds the text that was shown, its owner, group, mode and number of names
   are as they were in 2, and its access list is the one that the new file got,
   its name is removed and the folder synced. The list is compared by itself, as
   the mode need not show that it keeps somebody out.
6. If not, the two change back, once, and the person's text is not saved. If that
   fails, or something else than our file comes out, nothing is removed and the
   answer names the file that lies beside the other. So it does if the system
   calls the exchange in 5 failed and our file is no longer under its name: a
   file system in a program of its own can be interrupted and not know.

Wherever something turns out to be gone, the path is read once more before that
is said: an agent can have removed the folder and made it anew, with its text in
the file.

So nothing is removed that holds neither the text shown nor the one written. A
program that opened the old file before can still write into it when its name is
gone: `Late` keeps it open and finds that, at the moments the caller looks. Where
the file system cannot exchange two names, saving is refused. `Written` also says
when the folder could not be synced, so that the old text can be back after a
power failure, and which name could not be removed.

A file that is gone is made anew only when the person says so (`write/anew.rs`). The
text goes into a new file in the folder here too, which nobody else can open, and is
synced. Then a rename that replaces nothing gives it the name. If something has that
name by then it stays, and the answer says what it is, as with any change by another
program. If the rename is said to have failed, what counts is the name our file has. No
folder is made: that it is missing is an error and not news of the file, or nobody would
hear why nothing was saved. Of the old file one thing is known, whether its owner could
run it when it was read last. So the new one has the mode `0700` or `0600` and the group
of any new file, and one that held secrets does not come back open to others. Where the
folder of a Mac hands on an access list it is refused. Once our file has its name it is
not taken away again: if the folder was moved just then, the text counts as not saved,
and the file is where the folder went.

What stays open: a program that writes into the old file during or after the last
look at it loses that. The name of our new file, `.saving-` and two numbers, is
taken to be ours; after a crash such a file can lie beside the live one, and Git
lists it. A folder moved after the last look at it is not noticed. The worktree
is opened by its path at each save, so if another checkout stands there by then,
through a link or in its own right, the save goes into that one, but only if the
file there holds the very text that was shown. A saved file has a new creation
date and none of the file system's own flags, such as hidden, and attributes that
others change between 3 and 5 are lost. If others change the mode or the access
list then, the two change back, but until they have, our file stands at the path
with the old ones, and whom these let in can read the new text.

`code-text`'s `unsaved` says what becomes of the person's text when another
program writes the file, and the code view does nothing but by it. But for a
save nothing in it reads the disk: the view hands over what came of each read,
and a read that began before the one taken last does not count. `Disk` keeps the
text that was shown, from which the person's was made, and the newest news that
nobody has dealt with. From these two and the person's text `Disk::weigh` gives
the one answer there is:

- The file reads like the person's text: nothing is unsaved.
- It reads like the text that was shown: whatever was asked before has an end.
- It has another text and nothing is unsaved: that one is to be shown.
- It has another text and something is unsaved: the person is asked. They type on
  meanwhile, and answer with `Disk::keep_mine` or `Disk::use_new`.
- It is gone or cannot be read: with nothing unsaved there is no text to show,
  else the person is told. One that is gone they can have made anew with their text
  (`Disk::save_anew`). Else there is no choice but to wait for another text or to
  copy theirs. A file that is not UTF-8 is shown, but asks like one that cannot
  be read: the signs in the place of its broken bytes are never compared with
  what the person typed.

Another base, as after a commit, can take the place of the one there is under a
text that is open (`Open::rebase`). The text, its colours and steps, the
selection and the line at the top stay. What was kept in lines of the old base
goes: the folds that were opened, but for the one the cursor is in, and the
count of its screen lines.

A text is prepared in the background, and `Disk::put_in` shows it if nothing is
unsaved by then and neither this news nor a newer one was dealt with. It counts
as shown only once `Open` has taken it, which it does not after a scroll or a
click: else the old text would seem to be typed by the person and be saved over
the new one.

If they keep theirs, it counts from then on as made from the text of the disk.
That answers only the question that was drawn: if another text has come since, a
save would write over that though they have never heard of it, so they are asked
again.

If they take the new text, theirs is gone from the view, and nothing brings it
back. So the app first writes it into a file of its own. The new text goes in
only if it is still the newest one, the person is still asked about it, and what
they have is still what was put away. All steps end then. The new text was made
from the one that was shown and never from theirs, so of a line that stands in
both nobody can tell whose it is, and Undo could take out one that the other
program has written.

`Disk::save` begins to save the text of that moment, and `Save::run` writes it in
the background. All that follows is settled there and not on the interface
thread, which may stand still while the app closes. So `Disk` shares what it
knows with the save behind one lock, held only to move values and never while a
text is read, written or compared.

- The text is in the file: from now on the person's is compared with that one. If
  another was to be saved meanwhile, it is written right after.
- The file has another text, is gone or cannot be read: that is news like any
  other, and what was to be saved meanwhile is not written.
- Saving was refused, failed, was cut short or ended in a panic: the app is told
  why, and nobody knows whether the old or the new text is in the file. So what
  the person has counts as unsaved until the file was read, also where it reads
  like the text that was shown: they can have typed that back while the other was
  being written. If the file then has the person's text or the one shown, that is
  settled, and any other text asks.

`Disk::save_anew` begins a save like any other but for its first write, which makes the
file. It begins only if the file is still gone as far as is known. A text that is to be
saved meanwhile is written into the new file by an exchange. Nothing is stored of the
person's answer: after a crash the draft finds the new file with their text, or finds
that it is still gone.

While a save runs no news counts, and after each one, however it ended, the file
is to be read once more (`Disk::wants_read`). Nor does a read count that began
before that end. A save that is taken back has our file at the path for a moment:
a read of just then would find the person's own text, nothing would seem unsaved,
and the other program's text would be shown in its place. What only the log is to
have, `Save::run` hands back: names that could not be removed, and whether the
folder was synced after each text that was saved. Without that a power failure can
bring back the text of before.

A program that had the file open before a save writes into the one that gave
way. What it wrote stands nowhere else, and it is never taken for what is at the
path. `Disk::look` finds it, and is to be asked for with the read after each
save, with all news and when the file is left or closed. A look finds what is
there when it runs, and nothing while another look, or what that one found, has
the files. So the last one runs once the look before it is through and what it
found is stored, and not before the last save has ended: nobody else has the
file that gave way to it. When that is nobody has to work out. `Disk::accompany`
has something go along with what is known of the file, into `Unsaved` and back
and with each save until that has run, and it is dropped after the last of them.
A look hands out bytes, which need not be text. Once they are stored in a file
of their own they are known, and no look finds them again as long as the file
holds just these. But the old file does not go with that: the program may only
have paused, and what it writes next is found with all that stood before it.
`Found::of` tells which file it was, and `Found::goes_on` whether all that was
stored of it last is in there. Only looks let a file go. The last one is kept as
long as the file is open. One before it goes once two looks have found nothing
in it. Which one is the last is told by the number that the end of its save
took, as looks can come back in any order.

A program can write into such a file without an end, a log for one. So a look
reads the first 16 MiB and says whether the file goes on behind them. What stands
there is not kept: it is gone with the file, and the app has to tell the person.
Once such a start is stored, nothing more is found as the file grows.

A file that is left with something unsaved, or while a save runs, stays as an
`Unsaved`: the text, its steps, the selection and the `Disk`. The save goes on to
its end, and the file can be opened again before that. News that waited is
dropped, as the file is read anew when it is opened, but it counts as dealt with:
else a read from before the save ended would be the newest one. As soon as nothing
is unsaved the value goes, after a last look at the old files and at what failed:
if a save was cut short, only that failure tells the name under which the text of
another program now lies. After a save that failed the app reads the file once
more, or nobody would know.

`Disk::draft` is what the app stores against a crash: the text, the one of the
disk that it was made from, and the selection, without the steps. It has something
as long as anything is unsaved or a save runs, and nothing after a save, also if
the folder was not synced then. A text that comes from a draft counts as unsaved
until the file was read, as after a save that failed: the app can have died in a
save, with either text in the file. The stored form starts with a name and a
number. One with a higher number, and one that is cut short or broken, are two
errors, and the app keeps the file in both cases.

The app's place for them is `views/code/saving/store.rs`: a folder `code-drafts`
beside the settings, `0700` with files of `0600`, as these texts can hold secrets.
There is one draft for each path, and a path is the worktree and the path in it. The
name of the file is a hash of both, and the file says them itself, as bytes, so that
all of them are found after a restart. `Store::put` never waits. One thread writes,
for each path only the newest draft, beside the old one and renamed, with file and
folder synced. What could not be written stays in memory, and `Store::read` answers
from that and not with the older draft on the disk. `Store::retry` puts it once
more, but not where something newer waits or is being written. A file that cannot be
read is never written over or deleted, so the thread looks at the one there before
each `put`. The store is also told which one the person could not be shown: that one
can be read again a moment later, but nobody has seen it, so it is neither written
over nor deleted before somebody goes on with it. The line that names it goes in the
same call. A new draft moves it aside first, and what comes of the `put` says where
to. `Store::keep` gives a text a file of its own for 30 days: what the person gave
up for the text of the disk, and what another program wrote into a file that had
given way. Once it stands under its name it is kept: that the folder could not be
synced after it is only for the log, as after a save. Two copies of the app share
the folder without a lock, and for one path the last one that writes wins.

In the app the first change in a view claims the file, in the same call
(`views/code/saving/holders.rs`). While the claim stands no other view of it takes
a letter, so there is never more than one unsaved text of a file, and that view
alone stores or deletes its draft. After each change, each news of the disk and
each end of a save `Surface::settle` asks `Disk::weigh`, and with nothing unsaved
the claim ends. A draft is stored a second after the last letter and at most five
after the first one that is not stored, by one timer for each view. What was stored
is known by the versions of its two texts, so nothing is written twice, and a new
draft follows where only the text of the disk is another one.

What is unsaved in a file has one holder there: a view, or what a view has left, or
the store, for a draft of an earlier run whose file nobody has opened since. A view
hands on what it has when it goes, or when another pane asks for it, as the one in a
hidden tab stays. `Surface::give_up` is the only way to that: it takes the text, its
steps and the `Disk` out, and leaves the view empty. The first pane that shows the
file and was not typed in takes them at once, and else the next one that opens it
(`saving/left.rs`, `file/stays.rs`). If a save ends while nobody shows the file, what
follows from it is settled there, with one read of the file if only that can tell.
Such a view claims the file in the call that makes it, so it hands on what it has
also if nobody types in it. Until its base is known it shows the whole text without
marks. The thread that reads a file first asks the store for a draft, until it has
one answer. Each claim and each release of a file is counted, and a draft that was
read before the last of them is not used: the text can have been saved since.

At the end of the app `saving/closing.rs` stores all that is unsaved, and nobody is
asked what is to become of it. Closing the last window and quitting do so before
that, and ask only if it could not be stored, in the same question as for unsent
drafts. Where the app is ended from outside, it waits for the saves that run,
then for one more look for each file that was saved, also of a view that is
open, and then for the store: two seconds at most for the first two together,
and two for the store. It waits on the thread of the interface, so the
background says when a save has run, and what follows is settled by the one who
waits.

`Save::run` runs in the background and belongs to no view. When it has ended, the
view that holds the file then settles, and each pane with this worktree reads its
changes and the file again, as not every system tells of a write. Why a save failed
is kept for each file and not in the view, which can go before anybody has read
it. A name under which a text was left stays there until the person closes the
line, and all else until the next save begins or nothing is unsaved.

What another program wrote into a file that a save had just replaced is looked for
in `saving/looks.rs`, on a thread of its own, one look after the other. It keeps
what one has found as a text for 30 days before the next look begins, and nothing
breaks that off. If that begins with all that was kept of the same file before, the
program has only written on, and it takes the place of that: the new one is written
first and the old one deleted then, and the person is not told again. Else the
program can have begun anew, and both stay. A read of a file asks for a look by its
path. The last look needs no way out to be named: the first save of a view has a
ticket go along (`Disk::accompany`), and its drop notes one more look, after which
nothing is known of the file there any more. The lock is held only to note that, as
the drop is mostly on the thread of the interface. That thread is only told what
came of a look. What could not be kept is found again by the next one, and is said
once.

`saving/strip.rs` says one thing at a time below the text. To use the new text or to
discard theirs, `Store::keep` writes theirs first. If they have typed on by then, it
is written anew before the new text goes in, and nothing is discarded. Where the file is
gone the reason why the last save failed stands below the question, as the question is
there again after the next read.

`saving/shelf.rs` is the choice **Not saved** in the list of repositories, so that no
text is on the disk to which nothing leads: of a file that was deleted, of a worktree
that is gone, or one that was given up. It lists every file that has a holder, and the
texts that are kept. Those are looked for in the background at the start and each time
something was kept or deleted (`shelf::look`), by a task of the app and not of a view,
which can go before that. They stand in the one registry for all panes, so nothing is
read to draw a row. A look that ends after a later one has begun says nothing. Each
`File` hears of a change there, and by that its `Code`, also where only the list is
open. An unsaved file opens as any other, by `Code::open_worktree` and
`Code::select_file`, and stands where it was typed in (`File::go_to_cursor`). Where
`Repositories` knows no such worktree its text can be copied and deleted instead. Such a
deletion goes through the queue of the store (`Store::delete`), also for a draft that
cannot be read: a view that has it is over first, without a draft of its text
(`left::end_view`), and the pane that then opens the file again waits for the queue and
finds none. If it fails, the draft that was stored is there as before, and the row says
why; what was typed in the last second is in no draft, and goes with the view. Which row
is asked about, and which one failed, is state of the pane. Whether a kept file is a
text is told by its first 64 KiB, which are read for its head anyway, and by all of it
once it is to be copied. One that is none has no button for that and says where it is.

`File` puts no other view in the place of one that has a caret or was typed in, as
its steps would go with it: a new text goes in by `Disk`, a new base by
`Surface::rebase`, and the changes alone or the whole file are shown as the person
chose last. Words take its place only where the disk has no text and nothing is
unsaved. Where Git says that the file has not changed, the text that was read is the
base. Right after a save that answer can be older than the save, and the marks of
what was just saved would go. So the text that was saved here is the base only once
Git was asked after the end of that save (`holders::knows_last_save`). What Git says
of a worktree or a file, as that it is deleted, does not stand in the place of
something unsaved, nor that of a file which was saved since Git was asked. An error of Git or of the tree says nothing of the file, so it
takes the place of no such view.

Two texts of one version are the same, and two of different length are not. Only
two others of the same length are read, up to where they differ, and after a save
that is the whole file: so `OnDisk::new` compares in the background, and `weigh`
takes its answers for the versions they were made with.

### Agent Plans

Plans reads Core's agent plans (`roster::views::agent_plans`) over the
same authenticated local transport as Sheets. Any `plans.changed` can
change a dependency in another plan. Links in the focused plan follow Document,
Decision and Video IDs and any `responses.changed`, since a correction
names the new answer. A Sheet's title is fixed at creation. Linked changes
share one read per twenty seconds, including links in folded detail.
While a focused read is running or the selected finished direction's work
is missing, the displayed plan cannot rule out a newly added link. Target
changes during that time use the same twenty-second limit. A complete
focused read covers only changes received before it began. The worker reads
`/api/agent-plans` for every agent's plan, without
steps or finished directions, and, for the agent in focus, its plan whole from
`/api/agent-plans/{author_id}`. A finished direction comes without its work,
so the one in focus is read from `/api/agent-plans/{author_id}/nodes/{node_id}`,
and **Older** follows `closed.older`. It only
reads plans. A refused profile binding refuses the
whole read, whichever part it came from. A failed fleet read keeps the plans
last read and says so; a failed read of the plan in focus, or of a finished
direction's work, keeps what was read and says so too. Finished directions
read with their work are kept by node, and older pages while the first page
still ends where they began: a direction finished since moves the pages, which
are then read again. The roster says how each agent is. `plan_words::group`
puts each plan in a group from that and the plan: needs you, working, waiting,
idle, stopped, or state not known. A registered agent is called working, idle
or stopped only on a fresh state, so an unavailable roster never reads as
stopped agents. A row's second line is the step its work is on
(`current_step`, which the fleet serves only while a step is active) or what
it waits on. Its state counts
for a plan only while its registration is the plan's author: an agent no longer
registered is listed as stopped, also when another agent has
taken its name. `plan_tree::groups` leaves out the plan of an agent the roster
calls a swarm's (`LiveAgents::is_swarm_agent`, by its registration), so neither
the view nor the keyboard comes to it, and a link to it leaves the plans shown;
before the roster is read none is left out.
`plan_tree` draws the groups and opens one agent in its place. An opened agent
is a list of lines (`Line`); each has at most one action (`Act`), which a click
and **Enter** both do. The keyboard also stops on a direction, work item or
step with nothing more to read, so a link can bring it into sight. All
plans share one scroll area, so opening one moves the list only as far as it
needs to fit. Focus names the opened agent and what was chosen in it; with
nothing chosen it follows what the agent is on, and reading an explanation
holds the choice. Focus and what the person unfolded are local
to the frame; a refresh keeps them while the nodes they name exist. Plans
changes no plan; **Resume** starts an agent through the same action as Team,
and **Decide** opens Decisions. `plan_peek` draws the card shown while the
pointer rests on an agent's name in the panel or a pane header: it reads the
agent's inspection and, unless it is a swarm's, its plan on a worker once the pointer arrives, shows
after a short rest, and is cut out of native web pages under it. Each frame
closes it first when the profile, workspace, tab, panes or quick view it opened
on have changed (`settle_peek`).
A link to a
plan node, from a **Waits on** line or from Waiting on You, focuses it once the plan holding
it is read whole, since the fleet holds no steps. Plans read through the pane,
like the record readers, so their text can be selected and copied; they have
no conversation panel of their own. Plan frames reject another profile's
deferred result, and a read asked for an earlier focus. A link to a node in a
finished direction's work is found by reading those directions' work, and
then older pages of them (up to 20, kept as if **Older** had
read them); a node found nowhere, past those pages, or behind a read that
failed is said above the plan. A search stops once focus moves or another
starts, and is made once more when a refresh moved the pages it read. A
response link chosen in Plans opens Responses. A Document or Sheet link
closes the quick view and opens in a pane (`ViewEvent::OpenLinkBeside`). A direction
open from older pages stays in focus when a
newly finished direction moves the pages, until they are read again. The item
the keyboard is on, or a link opened, is scrolled into sight, and a finished
or dropped node shows nothing it waits on.

### Interactions

`roster::interactions::Client` retains a verified profile connection for all
list, history and detail pages. Bound interaction snapshots retain that client's
profile identity, while detail reads use the source's bound client. Every bound
request names the profile. Binding refusal
from optional state-history enrichment invalidates the whole snapshot, while a
failed state-history read remains an optional error. Native profile panes
consume these clients through their retained connection.

`roster::interactions` reads the versioned interaction summary, logical-message
history, standalone originals and paged delivery evidence over the authenticated
private socket. It never claims the inbox or scrapes terminal transcripts. Reads
are bounded by response size, nesting, page count and record count; malformed
timestamps, missing full bodies and unrelated conversation recipients are rejected.
Summary and history share the provider's snapshot token. Stable registration IDs
identify participants, including retired registrations; an unknown sender remains
unknown. A reverse relation keeps its recorded source ID. Full-body retention is
separate from the start of retained history.

Explicitly bound interaction panes retain one verified connection for summary,
state/history reads, detail navigation and linked responses. Deferred
snapshots and link requests check the full origin. Interaction and referenced
artifact discussions retain the same connection and profile-scoped draft keys;
unavailable or refused bound reads are shown as such.

`desktop::views::interactions` owns the visible window, filters, selected original,
peer-navigation stack and discussions. Reads run on a worker every 20 seconds
while visible; numbered requests prevent an older selection's read from replacing
newer state. New logical messages wait behind an explicit insertion control.
Selection and discussion survive filtering and changes to the time window; a
missing or failed reread leaves retained data visible. `ledger` builds fixed-height
rows and `layout` maps their shared time edges to the rail. Long gaps are
compressed, labels hold time still, and same-second messages keep separate marks.
Only rows near the viewport become native elements. Explicitly anchored
conversation entries group into contiguous runs, so an intervening unrelated
message never produces a backwards time span. Counts remain logical messages,
not delivery attempts or collapsed groups.

Consecutive exchanges with the same recorded counterparty collapse from two
messages, including both directions, when adjacent messages are at most fifteen
minutes apart. A different counterparty or an anchored discussion ends the run;
unknown actors are never grouped by a guessed identity. Expanding a group shows
its individual messages and preserves the original selected message.

State spans have a separate snapshot and stable registration identity. They are
sampled evidence: gaps and conflicting overlaps stay unknown. Message coverage
comes from finite provider-verified capture intervals, independently of state
coverage. Quiet rows require the complete unfiltered message population and
subtract every overlapping logical-message lifecycle, including pending spans.
A failed state refresh retains earlier observations with a stale notice.

The original is selectable plain text. The reader offers no Chat or Ask
action. A conversation already recorded about a message opens from its
conversation row or link in the existing stored conversation component with
kind `interaction`, pinned to the provider and immutable message ID.
The reader keeps the time, the position and navigation in one header line, the
exact timestamp on hover; the parties and recorded links come before the text,
and delivery evidence and technical attempts follow it. Eligible
recipients come from the recorded participants. The focused agent is selected by
default for both sent and received messages when eligible; the owner can switch
the recipient before sending. With no eligible focused agent, a sole participant
is selected, otherwise an explicit choice is required. A retry retains the chosen
registration ID. A changed connection cannot silently redirect it. These discussions never fall back to unanchored feedback,
edit the original, or infer an explanation for its send. No additional process,
web renderer or third-party dependency is introduced.

### Reviews

`roster::profiles::reviews` is the client for the independent reviews the
service keeps. It reads the paged list (`GET /api/reviews`) and individual
reviews with findings (`GET /api/reviews/{id}`). Its only write is
`POST /api/reviews/{id}/stop` for a queued or running review.
`Connection::reviews_listed` is read from the verified profile's capabilities, and
without it nothing asks for reviews. A list or record that does not decode is an
error, never a row left out, as a missing review would read as one that did not
happen. Values this version does not know (a state, verdict, severity or
verification mode) decode as unknown. A stop counts as refused only on a 4xx
reply with a reason and a code other than `outcome_unknown`. A success must
carry the requested review's record. All other outcomes remain unconfirmed.

`desktop::views::reviews` owns what was read, and reads only while shown. It
does not poll. A `reviews.changed` event refreshes the list and, if its ID
matches, the open review. Showing the view, `hello`, `resync`, a change
without a usable ID or a stream ending refreshes both. The stream runs on
its own I/O thread and stays open while hidden. Reads wait for the view to show.
It is opened again two seconds after it ends, where attempts that open nothing
cause no reads, and is not tried again on a service without it (404). Every read
and stop runs on a short-lived thread, since each waits on the service.

**Show older** appends the next page. A refresh reads the list from the top, as
many rows as are shown, and replaces it whole. That costs a few pages once older
ones are shown, and in return a change to a row on an older page is never missed
and nothing is merged. One read of the list runs at a time, and whatever asks
meanwhile gets a single one after it. The open review has its own reads,
numbered, so one begun before another review was opened or a stop was answered is
dropped. After any reply to a stop, everything is read again. How far a stop has
come is kept by review ID, and counts only while that review's record says it
has not ended. A failed read keeps what was read before and says that it may be
out of date.

`render::outcome` decides the words and tone in both the list and the open
review. Only a completed review with an explicit approval and no capture
gets the approval tone. A verdict counts for nothing before completion.
Unknown states and verdicts are named as such. The list and detail share
`Review.captured`, which defaults to false for older services. When Core
captures the reviewer's last message, a completed review needs attention
regardless of its verdict or finding count. The open review shows the optional
`parse_error` and the full `summary` as selectable plain text in place of the
usual Markdown summary and findings.

### Linux HTML document host

Linux uses WebKitGTK 4.1 inside the same native window. GPUI exposes an XCB
window; `webview-host` borrows that window identity as an Xlib handle for Wry.
The adapter changes only the representation of the XID and retains the source
handle's lifetime. It does not create a second connection or own the window.
The application selects X11 on Linux; Wayland desktops and Windows WSLg use
XWayland. A Wayland session without XWayland cannot host these child views.
Terminals and all navigation remain native GPUI rendering.

GTK initializes on the main thread with the X11 backend. A foreground task
services its events beside GPUI's loop, bounded to 64 iterations or 2 ms per
turn. Each native page registers its window and shares its parking state with
the loop. An unparked page keeps the 16 ms step while its window is visible
or its video is playing. Otherwise the loop waits 250 ms. Showing a window,
creating a page, returning to its tab or starting playback interrupts that
wait as soon as a page needs foreground dispatch. Minimizing keeps the native
page and its controls in place.
Native GTK key events forward configured application shortcuts and the fixed
window, library, settings and quit shortcuts to GPUI, while
ordinary typing and text editing stay in WebKit; authored IPC cannot invoke
those shortcuts. Within the window that has the keyboard, X gives a key to the
innermost window under the pointer that selects keys. A page's windows select
them only from a press in the page until the app takes the keyboard back or
another page is pressed (`give_keys`), so a page nobody pressed takes nothing
typed for the app. A video's page follows the same rule, by the same code. On Linux alone the reader scrolls such a page itself, by a script
of its own (`Surface::scroll`). The
press is heard in GTK: the page's own notice comes late from a busy page, and
its scripts can send one without a press. The notice, which chooses the page's
pane, counts only while the page has the keys by a press. A key that the page hands
on can overtake it, so it chooses the pane first too (`Browser::choose_pressed_page`).
A window that comes
back in front gets X's focus for itself, so its pressed page is given it again
(`Browser::refocus_page`), as long as its pane is the chosen one and no question
is open: the app also brings a window forward to focus something else in it.
One page in the whole app is the pressed one: whoever presses a page in a second
window and goes back to the first by the keyboard types for the app there.
While a page has X's focus GPUI knows no active window: the platform wrapper then
names the page's (`window_of_focused_page`), so Close pane, Close tab, Detach
session, Close window and Settings act on it. X itself is asked which has it, as
it is before the keyboard is taken back from a pressed page (`release_focus`):
with another program in front, that page is no longer the pressed one and nothing
else changes. A pressed page has Escape too. WebKit
passes a key its page did not use on to the view's parent widget, where
`on_unused_escape` hears a plain Escape. GPUI then gets it as if the window had, in a turn of its own,
since it may close the page. An Escape that ends a word of an input method stays with
the page, and the next one leaves it. Wry has WebKit show no word under way, so nothing
tells of one, but ibus and fcitx5 write it before they hand the Escape on: text that
came no earlier than the key was pressed keeps that key from the app. X's time for the
key is compared with this computer's clock, so with an X server elsewhere one Escape too
many can stay, or one that ends a word can leave. An input method that drops the word
and still hands the Escape on writes nothing, so that one leaves too.
WebKit also calls the Escape unused that closes a
page's dialog or popover; a start script (`DIALOG_KEEPS_ESCAPE`) prevents the
keypress after it, which makes it used. A page that closes something of its
own on Escape without preventing the key, or a dialog or popover inside a
shadow root, which the script does not see, also leaves the document at the same
press. The child follows pane bounds, interface zoom, theme and overlay visibility;
a pane another tab or workspace hides parks its view, hidden with its scroll,
until the pane is drawn again, and closing the document destroys it. A page destroyed
while it has X's focus, as by Close pane or Detach, gives it to the window first: X
would leave it with nobody. Child placement uses
physical pixels on Linux, and page zoom compensates for GPUI's fractional display
scale versus GTK's integer scale and for WebKitGTK's own scaling by the screen's text
resolution over 96 dpi (`Xft.dpi` without `GDK_SCALE`, as on i3). Teardown, queued GTK event dispatch and the
child's resize, show, hide and focus calls trap GDK X errors: closing the GPUI
parent can destroy its child XID before a queued property update or a late
resize runs. Expected BadWindow errors are logged at debug level; other
X errors are warnings. The trap is scoped to the document bridge, so a late child
update cannot terminate other native windows.
Native document clicks focus the GTK child so moving the pointer does not redirect
subsequent typing. Late page focus notifications are ignored while native overlays
or geometry gestures occlude the page, preserving the active native input field.
Native interface clicks restore X input focus to the original GPUI parent, not GTK's
intermediary window. GTK retains its registered GdkWindow, reparented beneath the
X11 container; replacing that window with a foreign one breaks GTK teardown.
The Wry patch destroys the GTK owner before the owned container synchronously,
including without a window manager, and uses a weak view reference in the IPC handler so
closing a document or switching revisions does not retain its ephemeral context.

Authored HTML loads only after native settings disable WebRTC (not governed
by CSP), DNS prefetch, hyperlink auditing and scripted clipboard/file access.
File chooser requests are cancelled. The shared content policy blocks network
requests, subframes, objects and forms; navigation stays within the document,
new windows and downloads are denied, and the only IPC message reports focus.
The local MIT/Apache-2.0 Wry patch enables the ephemeral WebKit context process
sandbox before constructing any view; the app verifies
that it is enabled before loading authored content. A bounded bubblewrap probe
runs before any web view; denied namespace creation disables Documents with an
explicit error while native views remain usable. Renderer load/process failures
also reach the native error view. The unsafe WebKit sandbox environment override
is refused. On restricted Ubuntu hosts the installer can enable the distribution's
`bwrap-userns-restrict` policy for the root-owned helper, preserving existing
policy and without changing global sysctls or granting userns to writable app
paths. Its child profile restricts capabilities. This optional system setup
requires sudo; refusal or failure does not block installing native views. `LIBGL_ALWAYS_SOFTWARE=1` selects
WebKitGTK's nonaccelerated drawing policy for headless/software environments.
WebKitGTK also draws that way by itself where GTK gets no GL context. With GTK's X
input method (`xim`) the view then has a window of X's own, for which GDK does not flush
what was drawn, and letters typed into the page stayed unseen; so the app flushes after
each draw (`show_what_is_drawn`). This was seen on a screen without GLX but with EGL and
Vulkan whole, not on a machine whose GLX fails in another way. GTK takes `xim` by itself
only for its own languages, such as Korean, where nothing names another input method
(`GTK_IM_MODULE`, the desktop's setting); ibus' module installed there did not change it.

### Profile Connections

A Connections pane belongs to the selected workspace's profile. The sidebar,
Jump and the new-pane chooser share one navigation path. It finds the pane by
its saved view kind across the workspace's tabs. Opening it uses an empty pane,
else splits the focused pane to the right in the current tab, through the
library's normal save path; Option-click on a panel row creates a tab instead. The store rejects
concurrent edits that would leave two Connections panes in one workspace. It
saves the pane as an extension on an empty chooser so earlier schema-v2 readers
can reopen the library. Folded sidebar sections retain their state in each window's Browser.

The sidebar and new-pane chooser use the shared inbox's set of connected
profile IDs to omit superseded requests and disconnected generations.
They compare full IDs and keep pending requests and reviews. The pane
builds its list from the complete overview, including earlier generations.

The sidebar (`peer_panel.rs`) defers a single click on a renamable row for
the system double-click interval on macOS and GPUI's interval on Linux.
Another press cancels the pending open. Menu actions and edits recheck the
workspace selection, connection key, peer ID and request or generation against
the shared inbox. Rename writes only the local alias and refreshes that inbox.
Disconnect passes the generation to the pane for confirmation.

The pane reads peer records through the workspace profile's verified owner
socket. A separate reader follows the profile event stream, preserving the
last cursor across reconnects. Its hello and change events trigger a fresh
overview, pending reviews and the selected generation's history. Changes during
a read schedule another read. The service owns the identities, message bytes,
review decisions, keys and relay. A relay upload has no terminal receipt.
The service's Connections fixtures are copied byte for byte into
`crates/roster/src/profiles/peers/fixtures/`. Both test modules (`peers.rs` and
`peer_shares.rs`) deserialize the checked-in reply fixtures; `peers.rs` also
uses a stand-in profile socket to check routes, request keys and JSON bodies.

The pane has two levels. With nothing selected it draws the list page
(`views/connections/list.rs`): every invitation not yet accepted and every
connection, as `list::Row`s stable-sorted into fixed groups (Needs you,
Connected, Waiting for them, Ended), so rows keep the service's order within a
group. Rows are not tab stops: the list holds one focus handle and a keyboard
cursor. Selecting a row draws its page (`views/connections/live/page.rs`): a
request's steps and facts, an incoming request's card, or a connection's
thread; `[` and `]` step through the list order, and Escape returns to the
list. The connect popover anchors under the list's **Connect a profile**.

A row's name is the owner's own `local_name` for that profile, else the
profile's display name, else "Unnamed profile". Renaming edits that name in
place (`live/rename.rs`) through the service's rename route; it is not one of
the pane's changes, so it needs no lost-reply retry and still works while the
event stream is stopped. The shared inbox numbers each overview request
when it starts. The pane shows the saved name until it applies an overview
requested after the save reply. That overview may already include a later edit
from another window. Withdrawing a sent request and removing an ended
request or a disconnected connection from the list are changes like the
others, each behind a question card. Times (sent, answered, last message,
ended) come from the service's RFC 3339 stamps and are drawn in local time; a
stamp out of form draws nothing. A sent request whose delivery is sending or
retrying reads as under way, never as an error; the line says whether it was
refused or did not get through and never names the relay.

The pane sends explicit owner actions on its bound connection. A retry after a
lost response reuses the same request key and body. A lost connection request
is offered again in the connect popover, or, once the popover has closed, as a
notice atop the column, since a pending retry holds back every other action.
Incoming messages can be passed or declined. Outgoing drafts can also be
returned to the local agent with a revision note. After a local disconnect the
thread ends "You disconnected" until the peer acknowledges the revocation. If
the relay refuses the revocation for good, an attention callout says so with
its code, because the peer may then never learn of the disconnect. A
connection the service ended with a `disconnect_reason` shows an attention
callout, "This connection is no longer active", with **Connect again…**, which
opens the connect popover with the peer's ID filled in. The service's note for
`relay_forgot` names the relay, which the pane never does, so that code's note
is not shown; any other code's note is. A reason out of form reads as none, so
it never makes the connection unreadable. The section marks the row **ended**, but the
CONNECTIONS heading does not count it: the connection stays listed after the
owners pair again, and the service tells the owner once.
History pagination uses the service cursor.

Shares of a Document or Sheet are read with the selected connection's history:
the newest page of `profiles::peers::shares` (a service without the route
answers 404, and the thread shows none). The thread merges them among messages
and events by when each was shared. While older messages are not loaded, a
share from before the oldest one shown is held back with them, except one
waiting for review. The waiting count adds the overview's waiting shares to
its waiting messages, and the per-connection count reads the shares the review
queue's first page carries. Keep and Decline go through the share review
route, and Delete through the share's own route, with the same request key and
lost-reply retry as a message decision. A share decision counts as done once
the connection's count reaches zero or the shown share left review; a
deletion once the share is no longer listed. A share's title is the peer's
text and is drawn as plain text.

A kept share from the peer whose `kept_as` is empty, of a kind the client
knows, offers keeping it as the owner's own through the share's keep-as route:
a Document at once, or a Sheet owned by an agent chosen from `LiveAgents`'s
registered names. The keep goes through the same request key and lost-reply
retry, and counts as done once the shown share names what it became. The
service's busy answer (it was calculating another Sheet), a 507 over the
Document or Sheet limits and a bare 404 for an agent no longer registered are
shown as refusals, so the next try goes under a new key; the roster also
refuses a record of the other kind than asked. `LiveAgents` keeps the sorted
names until the agents change, so the open chooser does not sort per frame. The kept Document's metadata
and Sheet record carry `origin::Origin`, read leniently so an origin out of
form reads as unknown; the reader's bar and the open Sheet's bar draw a known
share origin as "From" and the connection's name at keep time, as plain text.
Once a share names what it became, its card offers opening it: the Connections
pane emits the Document or Sheet as a `decisions::Link`, its view pane passes
it on as `ViewEvent::OpenLinkBeside`, and the browser splits the pane with
`Beside::Opening`, which shows the workspace pane in the new pane and records
the link as that pane's owed opening, kept while the split's save is
deciding it, exactly as a new-pane chooser's opening is.

`views::share_menu::ShareMenu` is the Share control in the Document reader's
and the open Sheet's bar. It lists the connected profiles from the window's
shared `peer_inbox::Inbox` for the reader's connection, taken when first
drawn, so it starts no read or stream of its own, and it is drawn only once
that overview was read. A choice sends the revision shown (a Document's
revision ID, a Sheet's ID with the revision read) under a fresh request key;
a lost reply keeps that key and body for Retry, so the service answers a
retry with the share it already made. A refusal is shown as the service
words it. The outcome is shown only while the reader shows the revision it
sent. One share is in flight at a time. The Document's page is a native view
drawn above GPUI, so `ViewPane` hides it while the menu's list is open, on
top of what the window asks (`occlude_web`). When reads
fail the pane retains the last snapshot and pauses changes. The separate sample
preview uses in-memory records and decisions which expire when the person exits.
They are held in the service's own record shapes, so the preview is drawn by
the same code as the live pane. The pane saves nothing in `settings.toml`; an
older file's `[connections]` section is ignored and dropped on the next save.
Neither path sends keystrokes to a terminal.

### Agent browsers

An agent that drives a browser with
[agent-browser](https://github.com/vercel-labs/agent-browser) gets a Browser
row under it in the sidebar. `agent_browser` finds the sessions from the files
agent-browser keeps next to each session's socket, in
`AGENT_BROWSER_SOCKET_DIR`, else `$XDG_RUNTIME_DIR/agent-browser`, else
`~/.agent-browser`; sessions in a namespace (`AGENT_BROWSER_NAMESPACE`) are not
read. Every two seconds a background read lists `<session>.pid` files and keeps
those whose daemon is running (`kill(pid, 0)`). It reads the tab's DevTools id
and address from `<session>.target`. It starts no
process and opens no connection, so without agent-browser it costs one failed
directory read. A session named exactly as an agent on this machine belongs to
that agent; other sessions are not shown.

Agent Interface Core also opens a clean browser for an agent and records it on the
agent: the agents list carries a short `browser` link (its session, whether it
is open, whether it shows a window), and `agent.browser.changed` events update
it in the roster by agent name. An agent with a link on record gets its row
from that record, never from session files, and the row shows only while the
link is open and the agent runs on this machine, since the owner's DevTools
endpoint is on that machine's loopback. Choosing it reads
`GET /api/agents/{name}/browser` on the workspace's profile connection for the
endpoint, page and start time, and watches it as a named browser is watched,
below. Clean browsers are always headless and the agent's, so the view's
header says only since when it has been open, and the app never closes one.
The same answer lists the browser's pages (`pages`: id, address and title,
in Chrome's order, the id being Chrome's target id), owner-only; a missing
list means unknown and an empty one means no page. The agents panel draws
one row per page, named by its title, else its host with the port its address
names, else its address; with
the list unknown it draws one row as before, and with no page one
`Browser` row. A signed-in browser an agent holds on this machine is listed
the same way from `pages` and `target` of `GET /api/browsers/{id}`, each row
named by its page and then the browser, with one row by the browser's name
while its pages are unknown or it has none. One held on another machine has a
single row, with its name and the machine's, that opens nothing, as its
endpoint is on that machine's loopback: its detail and pages are never read,
and the new-pane chooser, which lists what it can open, leaves it out. The
DevTools endpoint of one held here is read
from that route at each open and never kept across holds: a reply is used
only when it is that browser, on this machine, in the hold asked for
(`holder.since`), which a row or chooser entry carries from when it was
drawn; pages are kept per hold, and a view of a hold that is no
longer listed stops its stream and says the agent no longer holds the
browser, in a hidden window too. While a hold's browser goes to the person and
until the agent goes on, `held_browsers::following` rests its views: they drop
stream and picture and say whom they wait for (`handover_view`). Chrome starts
again each time, so the endpoint is another one after it, which only the
browser's record says and no event carries: that record is read for a view that
rests, or can't reach its browser, once for each read of the held list. A
reading that found the view in reach again doesn't count, nor does one from
before the browser was opened anew: what an opening reads may arrive last and
be the oldest, so another reading follows it. An answer counts only while no
later reading or pause overtook it. The view goes on
in its pane, without moving the person there. At a new endpoint it follows the
page the service names, as the earlier pages are gone; at the same one, as
after a refused step, it keeps the page the person chose. A list with an entry that cannot be read
ends no hold and is read again. A hold Access watched before the list here
showed it is read for at once, and only a list read after that can end it.
Pages are read only for the browsers whose rows the
panel lists: at once for one not read yet, then every two seconds, each
browser on its own and one read at a time for it, keeping the last list when
a read fails and dropping browsers no longer listed, with any read of them
still under way. Clicking a page's row watches that page strictly: the stream
never falls back to another page, on the first attach or on reconnecting,
and when the browser no longer lists it the view says the page was closed.
Every pane showing an agent's clean browser shows the same page: a page
chosen from a row stays chosen when the chooser shows the browser in another
pane, while Core still lists it. Otherwise a view opened from the chooser
names the target Core gives as a hint, else the first page, as before. Of
several clicks while Core is asked, only the latest for the same place, an
empty pane or the sidebar, opens, whichever browser each was for. Pages are read
again for a browser listed anew, and a failed read waits for the next turn.
When a read roster says the browser is no longer
open, the view stops watching and says so, and its pane keeps saying so
until it is closed or the browser is opened anew; a roster not read yet, or
whose last read failed, closes nothing. A choice made in an empty pane's
chooser opens the view in that pane, and the endpoint's answer opens nothing
once the workspace, its connection or the library changed, or the agent left
this machine, while it was read. A workspace's Browser panes close when its
profile changes or becomes unavailable. Agents with no link on record keep
session-file discovery, though in a workspace with a profile the chooser
lists no browser until its roster is read.

An agent can open a preview browser through Core, to look at pages it serves
itself. A sandboxed agent's opens only those, on the ports set aside for it. One
without a sandbox has a browser of its own, without the person's sign-ins, which
can open files and any site. The agent's mode says which of the two it is.
`profiles::preview_browser` reads it from
`GET /api/agents/{name}/preview-browser`: the fields of a clean browser, in the
same types, and those ports (`port_range`, its last port included; missing when
it has none), which the read gives while the browser is closed too. The
agents list carries it in short as `preview_browser`, beside `browser`: an agent
can have both, and a change of one leaves the other. All of it needs
`preview_browsers_v1` in the profile's capabilities; without it the route is not
asked, the event is not subscribed to and the field in a record is dropped. The
app never opens or closes one.

All that is said above of a clean browser on record holds for a preview browser
too, and for each by itself. `own_browsers::OwnKind` says which of the two is
meant: which link of the record counts, which route is read, and what a row
without a page says (`Browser`, `Preview browser`). The kind is part of a row's
ID and of the key its view and its pages are kept under, so one of them opening,
closing or changing its page leaves the other as it is. The preview browser's
rows come after the clean one's, and it is never looked for among session files.
The ports set aside are not shown: a page without a title is named with its own.

The Browser view is a pane that stays in memory: the library saves it as an
empty pane, so earlier readers can open the library and the view is not
restored. While the view is shown, `agent_browser::stream` runs a Chrome
screencast of the agent's tab. It finds the Chrome whose parent is the
session's daemon, reads the DevTools port and browser id from the
`DevToolsActivePort` file in that Chrome's `--user-data-dir`, and opens a
WebSocket to `127.0.0.1:<port>/devtools/page/<target>`. Before each
connection, and again once it opens and before anything is sent on it, it
checks that the browser id in Chrome's `/json/version` is the one that file
names, so a retry never watches another Chrome that took the port. A named
browser Agent Interface Core runs, watched from the Access pane, and an agent's clean
browser are watched through the browser endpoint Agent Interface Core gives the owner
while that Chrome runs on this machine. Core's proxy serves only
`ws://127.0.0.1:<port>/devtools/browser/<token>`, with no `/json/*` listing
and no page endpoint, so `stream::endpoint` accepts only that shape (loopback,
a token of letters, digits and hyphens, as Chrome's browser id is), and the
Access pane and the agents panel open a view only on an endpoint
`stream::watchable` accepts. It lists pages with `Target.getTargets`, and attaches to
the page Agent Interface Core names, else the holder session's tab, else the first page
(a page named strictly, and nothing else),
with `Target.attachToTarget` in flat mode; only targets of type `page` are
considered. Chrome then sends the page's
answers and events on the same connection marked with the attachment's
session: every message to the page carries it, messages of other sessions
are ignored, and the page's address and title are read with
`Target.getTargetInfo` outside any session. Chrome refuses a request in a
session it no longer holds without naming the session, so such a refusal is
taken as the page's, and a refused listing as the page gone. The attachment
ending, or the page closing, ends the connection, and the client tries again. Agent Interface Core sizes
and shows these browsers' windows, so their views set no viewport and have no
Open in Chrome. The client sends seven page methods only:
`Page.startScreencast`, `Page.screencastFrameAck` and `Page.stopScreencast`
for the picture, `Page.captureScreenshot` for a hidden page's (below), and `Input.dispatchMouseEvent`, `Input.dispatchKeyEvent`
and `Input.insertText` for what the person does in the view. No script,
page or emulation method reaches the page, so the agent's screenshots and
commands are unchanged by it, and agent-browser's own stream keeps working
beside it. Chrome keeps a few frames in flight and sends
more only after they are acknowledged. Each frame is decoded into one slot that
a newer one replaces, on a thread of its own, so that input never waits for it:
a PNG takes up to 33 ms at 2880x1800. No more are decoded at once than Chrome
keeps in flight, but for a moment after a restart.
One overtaken while it was decoded is dropped.
Measured on 23 Dec 2026 on Linux against a stand-in browser that sent 2880x1800
JPEG frames, at most 60 a second, one run each: with JPEG decoded on the client's
thread a key left after a median of 9.9 ms (90% within 19.1) and 51 frames a
second were taken; on a thread of its own, 2.8 ms (5.1) and 60.
Frames put in the view's slot are acknowledged when the view takes one to
paint, together with those it replaced. Dropped frames, and those that cannot
be decoded, are acknowledged at once. Frames
never queue, and a view that is not painting pauses Chrome after a few frames
instead of decoding a full-rate stream. Chrome drops what the page draws
meanwhile, so the client asks Chrome to keep the newest frame and send it at the
next acknowledgement (`sendLastFrame`). Otherwise a page that changed while
the view did not paint and then stood still would keep showing an old
picture. Chrome before 154 ignores the field, so there the last change can
be missing after such a pause until the page changes again. Chrome
sends each frame at the page's own pixel size, 2x on a Retina display or
with `--force-device-scale-factor=2`, together with the page's size in CSS
pixels. The view draws the whole frame at the largest size that fits the
pane below its header, at the pane's top and centred across it (`placed`, to
the whole pixel): a band left by a different shape falls to both sides or
below, in the pane's own surface.
`browser_view::room` limits that size. A page whose browser draws above 1x is
never enlarged beyond its own pixels, nor drawn above one point per CSS
pixel, as a browser at 100%, so a wider pane leaves a band on both sides.
With the interface size above 100% it stops at its own pixels too. A 1x
page still fills a larger pane. The stream takes the browser's scale from its
first live frame, the pixels it holds for each CSS pixel, and limits only the
frames after it (below); a screenshot, which does not say the page's
size, is sized by it too, so a page keeps its size on screen when it goes
hidden. Until a live frame came, a screenshot counts as 1x. `fit` gives a
frame that fills the room but for a pixel exactly its own pixels on the
screen, from a corner on a whole pixel: the renderer filters any other size,
which softens text even when it is one pixel out. agent-browser's own stream is not
used: it caps frames at its recorded viewport and reports that, rather than
the page's real size. Every two seconds the client reads the tab's address
and title from Chrome's target list (`GET /json/list`). The header names the
page by its title, else by its address's host; when that read fails, the
address is the one in `<session>.target`. A view hidden within its window, as by
another tab or an expanded pane, or closed stops the screencast; hiding the
whole window does not. When the page can't be reached, the client tries
again every two seconds; when discovery no longer finds the daemon, the view
says the browser ended. A new tab bound in `<session>.target` starts a new
screencast. After some navigations Chrome sends no frame of the new page
until it changes again, so whenever the listed address changes, the client
stops and starts the screencast once, 1.5 seconds later, which sends the
page as it is. No frame cancels it, since a frame may still be the old
page's. A page that keeps its address is never restarted, and neither is a
reload or a quick return to the same address within one two-second listing.
Chrome refuses a restart for a moment while the next page takes over from the
last. The client then stays connected, and stops and starts the screencast
again, as JPEG, every 50 ms; the view keeps its picture and the client keeps
sending input, though a key sent just before the next page takes over can be
lost. After a second of refusals the client connects again at once, and only
if that connection fails does the view say the page can't be reached. This
holds for every restart the client makes itself, also for another size or
format (below). In 160 navigations with restarts, most timed to meet that
moment (Chrome 159 on a Mac, 23 Dec 2026), 31 were refused, and all were
accepted again within 51 ms.

Chrome sends no screencast frames of a page in the background, behind the
page its agent uses (it attaches and takes input, but is not visible), and
Core gives each page no window of its own. Chrome says so with
`Page.screencastVisibilityChanged`, both when the screencast starts and
within milliseconds of the agent switching pages (measured with Chrome 158
headless). While it says the page is hidden, and the view has taken the
picture before, the client sends `Page.captureScreenshot` (JPEG 90)
once a second, one at a time, waiting up to five seconds for each.
Three consecutive unusable captures or one timeout mark the picture stale
until the view takes a new screenshot or live frame. Screenshots are never
acknowledged. From the moment the page is hidden the
header marks the view **View only** and the client drops the person's input,
but a release, since a picture up to a second old is no safe target for a
click; this holds across reconnections, and only the view drawing a
screencast frame that came once the page showed again ends it. A known limit: a screenshot does not
tell the page's scale, so a page of a 2x browser that is hidden when the view
opens fills a pane both wider and taller than the page (1440x900 points)
until its first live frame, larger than its own size and, on a 2x screen,
slightly soft.

Chrome answers every start of the screencast with a frame, also of a page that
stands still. `stream::owed` holds it to that: when a start has brought no frame
that can be shown within five seconds, the page is silent. On macOS the page of
a minimised or hidden Chrome window is. The wait begins when a start is sent and
goes on through further starts and an immediate new connection, so that quick
restarts don't put its end off. It ends when a frame that came after the last
start is put in the view's slot, not when one arrives, since an outdated or
unreadable one is never shown. While Chrome calls the page hidden, or a frame
lies in the slot because the view is not painting, the time does not count, and
a page out of reach owes nothing until the next start. The view then says that
the browser sends no picture, or, over the last one, **View only** and **Refresh
failed**, and the client drops the person's input as on a hidden page, until the
view draws a new frame. While it is silent the client starts the screencast
again every five seconds, since a page that can be drawn again but stands still
sends nothing by itself, and the input that would start it is dropped. Before
that no request is sent for this: the client starts the screencast at a rest, at
the input that ends it and at a new address anyway. A known limit: a page that
rests on a good picture and then stops at the same address is found only by the
next input or resize, so that first click is still sent; typing without a pause
puts the rest off, so those keys are sent until about six seconds after the last
one; and a browser that answers with an old picture is not found at all.

Core runs the browsers it watches through its endpoint at a desktop size (a
1440x900 page), which the view never changes: it draws the whole page scaled
into the pane, keeping the desktop layout rather than a narrow one. 300 ms
after the pane settles, or the page has another size, the view asks for
`maxWidth`/`maxHeight` of the size it draws in the screen's pixels, and the
stream restarts the screencast with them when they differ from the last.
Chrome fits the page in them before it encodes a frame, and never enlarges
it, so the request is the same at any browser scale: a 2880x1800 page in a
2026 pixel wide pane comes 2026 pixels wide. The side that decides the size
is asked exactly, and the other rounded up from the page's proportions, so
its rounding costs no pixel of the first, and a pane that changes only the
room the page leaves free restarts nothing. While the screencast restarts, the view keeps the last frame
and the page keeps taking input.

A page at rest is shown as PNG, a moving one as JPEG. Chrome's JPEG frames
halve the colour resolution (4:2:0) at every quality, so coloured text is
duller in them than on the page; a PNG holds the page's own pixels, but takes
longer to encode, send and decode. One screencast serves both: the client
stops it and starts it in the other format, with the same limit, so the
picture keeps its size and place, and the view keeps the last frame until the
next comes. A page rests once it has had neither input nor a new frame for
400 ms, the view has taken the last frame, and the page is not hidden. After
a key or text it rests one second later at the soonest: with 400 ms alone,
slow typing would switch the format, and with it the tone of coloured text on
the whole page, twice with every key. That second counts from the key, not
from the last frame, so the blinks of a caret do not put the rest off for
good. The
rest ends with any input but a mouse move with no button held, or with two
frames less than 250 ms apart by Chrome's own times. The first frame after a
start does not count for that: it is sent for the start. Chrome encodes frames
side by side, so when the page changes just after a start, the new picture can
arrive before the older, larger one, which would then stay on a page that
stands still. So a frame that is older, by Chrome's times, than the first to
arrive after the start ends the rest too, and the restart as JPEG sends the page
as it is. While frames are JPEG, the PNG of the next rest does. So a caret blinking
every half second leaves the page in PNG, and a page that changes about three
times a second keeps the format it has. The input that ends a rest is sent right
behind the stop and the start as JPEG and waits for no answer; no rest begins
while input waits to be sent. A frame that still comes in the format no longer
asked for is acknowledged and dropped undecoded, so it never takes the place
of a newer one. Every new connection starts as JPEG.

The switch costs the first input nothing. Measured on 23 Dec 2026 with Chrome
159 on a Mac, for a key and a wheel turn after a rest, on a text page and a
photo, at 2026x1266 and 2880x1800, 20 times each, up to the arrival of the
frame that shows the input, without the app's decoding and painting: the
median was 5 to 14 ms shorter with the switch than with JPEG 90 throughout.
With PNG throughout, a key on the photo at 2880x1800 took 152 ms, against 42
with the switch. The PNG came 26 to 47 ms after the stop for text, and up to
153 ms for the photo.

Moving frames and all screenshots are JPEG 90. At one frame pixel per device pixel, 80
leaves marks around letters and smooths fine grain in photos. On 2880x1800
frames (23 Dec 2026, Chrome 159 on a Mac, one run each), 95 looks the same as
90 on text and code but sends 27 to 28% more bytes there and 82% more for a
photo (a generated landscape).
A page redrawing a generated picture on a canvas every frame came at 60 frames
per second with 90 and at 43 with 95; scrolling text, code and a photo came at
41 to 51 with 80, 90 and 95 alike. PNG gave 9 to 10 on that canvas and the
photo. No video was played.
An earlier comparison, on 14 Dec 2026, ran against headless
Chrome on an Apple silicon Mac at Core's size (`--window-size=1440,987`,
page 1440x900 CSS px, scale 1), on a page of four columns of 13 px text
with a text field. For each setting: one still frame's size; the time from
`Input.insertText` to the next frame (30 keys); and over five seconds of a
scrolling animation, frames per second, bytes per frame, and the CPU time
of Chrome and its child processes. Decode time is the client's own decode
(`image` 0.25.10, base64 then JPEG then BGRA swap, release build, median
of 40) on an AMD EPYC 9355P Linux host.

| Quality | Frame size | Still frame | Key to frame (p50 / p90) | Moving: fps, per frame | Chrome CPU | Decode |
|---|---|---|---|---|---|---|
| 80 | 1440x900 (no limit) | 298 KB | 26 / 41 ms | 57, 311 KB | 83% | 4.4 ms |
| 85 | 1440x900 | 331 KB | 25 / 32 ms | 57, 348 KB | 87% | 4.6 ms |
| 90 | 1440x900 | 378 KB | 20 / 23 ms | 57, 403 KB | 96% | 4.9 ms |
| 80 | 1100x688 | 185 KB | 21 / 26 ms | 57, 194 KB | 60% | 2.8 ms |
| 80 | 960x600 | 153 KB | 20 / 25 ms | 57, 159 KB | 46% | 2.2 ms |
| 80 | 720x450 | 91 KB | 8 / 27 ms | 57, 98 KB | 32% | 1.3 ms |
| 90 | 960x600 | 196 KB | 19 / 27 ms | 57, 209 KB | 53% | 2.5 ms |

90 costs about a quarter more bytes than 80 and up to a sixth more Chrome
CPU, and at 1440x900 was no slower from key to frame. Limiting the
frame to what the pane draws is the larger saving: a pane drawing 960x600
device pixels gets about half the bytes, half the decode time and nearly
half of Chrome's CPU.

The agent's browser takes the pane's size, as a terminal does, so the agent
works on the same page the person watches, at one CSS pixel per point. When
a view first shows a page, is chosen, or has been resized or moved to a
display of another scale and held still for 300 ms, it runs
`agent-browser --session <name> set viewport <W> <H> <scale>` off the UI
thread: W and H are the width and height in points of the area below the
header, rounded and kept to 320 to 4096 wide and 240 to 4096 high, and the
scale is the window's, 2 on a Retina display. The scale is always given,
since agent-browser otherwise sets it to 1. A narrow pane gives the site's
narrow, responsive layout, which is the page the agent sees. The change goes
through agent-browser, not DevTools, so its record of the page stays right,
and the client still sends only its seven methods. Only a browser the
daemon started is resized: one agent-browser attached to may be the
person's own Chrome. This works on Linux too, where the view also reads the
daemon's Chrome process, while Open in Chrome stays macOS only.

The command is sent only when the size or scale differs from the last one
set for that tab, or the page shows another size. A frame never sends it,
so a viewport the agent sets for itself, as to try a phone layout, is left
alone until the next resize, change of scale, choice of the pane or new
page. A size is recorded only once agent-browser has set it, and a command
that failed leaves it unknown. One command runs at a time for a tab, and the
newest size waiting is sent after it; a command that has not answered in 5
seconds is stopped. Of two views on one browser, the one chosen last sizes
it, as tmux sizes a window for its latest client, so a window resize that
moves both counts only for that one. Before any choice, or for a browser
that started anew while no Browser pane was chosen, the first view to ask
sizes it, and when the view sizing a browser goes, the next view to ask
takes over.
agent-browser starts a new browser for a session that has ended, so the
command runs only while discovery's files still show the same daemon; a
session ending in the moment between that check and the command can still
be started again. The program is found on `PATH`, else in
`/opt/homebrew/bin` or `/usr/local/bin`, since an app started from the
Finder may not have Homebrew on its `PATH`. Closing a view leaves the
viewport as it is. A failed command is logged once, or quietly for a session
that ended, while the view keeps fitting the frame, which then matters only
before the first size lands or when the size is clamped. In headless mode
the frames stay at one pixel per CSS pixel even with the scale at 2; the
scale doubles only the agent's screenshots.

agent-browser records whether a session is headless only in its daemon's
memory. The view reads it from the daemon's Chrome child process: its command
line has `--headless` when it has no window. Open in Chrome activates that
Chrome process with `NSRunningApplication`, which brings only that window
forward and asks for no permission. For a headless session it opens the
page's address, HTTP or HTTPS only, in the person's Chrome by running
`open -n -a "Google Chrome" --args <address>` as an argument vector, and
`open <address>` when that fails. Each agent's headless Chrome registers as
a running Google Chrome too, so plain `open -a` could hand the address to
one of them; `-n` starts Chrome with the default profile, and Chrome's own
single-instance check passes the address to the person's Chrome. That
needs the agent's Chrome to have its own `--user-data-dir`. The button is
disabled, with the reason in its tooltip, on Linux; for a browser the daemon
did not start; and for a headless session whose Chrome has no
`--user-data-dir`, uses the person's default Chrome folder, or runs while
the person's home folder is unknown, or whose page has no web address.

The person uses the page in the view as in a browser. Input goes on the
view's own page connection, from the client's thread, and never through
agent-browser, so it does not wait behind the agent's commands; Chrome takes
both, and the agent's next snapshot shows what the person did. The view maps
a point in the drawn frame to the page by the frame's own scale, the page's
CSS width over the width drawn, which is right at any window scale,
letterboxed or not, and one CSS pixel per point once the viewport follows
the pane. Presses and releases of the left button with their click count,
moves with the button held, and the wheel at the pointer go as
`Input.dispatchMouseEvent`. A right or middle press, a Ctrl-click, which is
a right click on macOS, or a Cmd-click could open Chrome's own menu or a
link in a new tab in a browser window the view never shows, so those
presses are not sent to the page. Nor is the second or a later of quick
presses when the page did not get the one before (`browser_view::pointing`):
the first press on **Not now** takes the notice away and the page moves up
under the pointer, so the next one would click there. A right or middle press
changes nothing else; a Ctrl- or Cmd-click, like any left click on a pane,
selects it and gives the keyboard back to the app. Presses and releases carry no
modifiers at all, since a Shift-click opens a link in a new window and an
Option-click downloads it; moves carry Shift and Option, and the wheel
Shift, which scrolls across;
trackpad deltas keep their smoothness, and a wheel's lines are 40 CSS pixels
each. Nothing beside the frame reaches the page, except that a drag begun
inside keeps sending its moves and its release at the frame's nearest edge.
A button released while no frame was drawn, as during a reconnect, is
released in the page at the next move, and a release while the page can't be
reached waits for the next connection. A pointer that leaves the frame, or
the window, with no button held moves once just outside the page, so its
hover ends.

Hover and the wheel reach the page whenever the pointer is over the frame in
the active window. A press the page gets gives the view the keyboard and a
1-point focus ring; a press anywhere else, or a shortcut that moves to
another pane, takes it back; without a page shown, a press in the view does
not take it. In an expanded pane, Escape first restores the layout, as for a
terminal, unless the input method is composing. While the input method
composes, keys are its own, and no key is sent while the view shows no page,
as when the page can't be reached; a composition or typed key still pending
is dropped when the view loses the keyboard or the page. The window's
shortcuts run before the view and keep working. A key the app or its menu
acts on is never sent as well: the view skips any key with a key binding, a
workspace command or a numbered selection, which covers Cmd-Q, Cmd-N, Cmd-O,
Cmd-comma and the configurable chords, and Cmd-C, Cmd-V and Cmd-X, Ctrl on
Linux, are not sent either. Named keys and combinations with Ctrl or Cmd go
as `Input.dispatchKeyEvent` key down and up from the view's key handler. On
macOS, Chrome runs no editing command for its usual editing keys by itself,
so the view adds them from its own small table: `selectAll`, `undo` and
`redo` for Cmd-A, Cmd-Z and Cmd-Shift-Z; moving by word with Option-Left and
Option-Right, to the line's ends with Cmd-Left and Cmd-Right, to the
paragraph's ends with Ctrl-A and Ctrl-E, and to the
document's with Cmd-Up and Cmd-Down, each Cmd/Option motion extending the
selection with Shift; and deleting a word with Option-Backspace and
Option-Delete, to the line's start with Cmd-Backspace, or to the paragraph's
end with Ctrl-K. A Cmd key that types nothing also goes
on to the system so that Cmd-` still switches windows; Cmd-Enter, Cmd-Space
and Cmd-Tab carry a character, which a held key would also insert, so they
stop at the view.

A printable key is left to the platform's input method, which the view
registers while it has the keyboard: when its text is the key's own
character it goes as that key, with its text, so the page sees keydown,
keypress and input; text the input method composed, from a dead key, a CJK
input method or the emoji picker, goes as `Input.insertText`. The view keeps
the composing text only to tell the platform that a composition is under
way; the page shows nothing until it is committed, and the input method's
own window shows it meanwhile, by the page point last pressed, wherever the
page is drawn by then. The page's pointer shape is reported only
through methods outside the seven, so the frame shows a plain pointer. A held
key repeats in the page, as in a browser, rather than opening macOS's accent
menu, which needs text the view does not have; accents come from dead keys
and input methods.

The client keeps the input waiting in order. At most one mouse move and four
wheel turns wait for Chrome's answer: beyond that a newer move replaces
the next one waiting and wheel turns add up, also when moves and turns
interleave, each turn keeping its own point, so moving while scrolling or a
fast trackpad never builds a backlog in the client, and an answer not heard
within a second counts as one. Chrome may answer a turn before the page has
scrolled, so an answer does not say that a press would meet the new position. Chrome answers a wheel turn after about 33 ms,
two pictures of a page that draws 60 a second, so a client that waits for each
answer halves the rate. Measured over DevTools without the app, Chrome 159 on a
Mac, 60 turns a second for two seconds on a long public page, JPEG 90, pictures
a second in which the page had moved, at 1x (one run) and at 2x (two runs):

| Turns waiting at most | 1x | 2x |
| --- | --- | --- |
| 1 | 28 | 27, 27 |
| 2 | 38 | 38, 45 |
| 3 | 53 | 48, 53 |
| 4 | 57 | 49, 52 |
| no limit | 57 | 52, 53 |

When turns are under way together Chrome can keep the scroll open after the last
one: the page then does not settle on its snap point or say `scrollend`, and the
next turn still moves the area the last one did. So 50 ms after the last answer,
if no turn waits, the client sends one more turn without distance, which ends the
scroll; a page that listens for wheel events sees that one event more. Turns that
were each answered before the next need none. On a page of our
own, 30 swipes each: with one turn at a time neither fault came, with four and no
closing turn the page stood off its snap point once and the next turn moved the
old area 5 times, with the closing turn neither came.

Presses, keys and text are never joined or reordered, so a move waiting is
sent before a later press. The platform repeats a drag held still every 16
ms; the view sends a repeated point once. The client waits in `poll(2)` for
Chrome and for the view, which writes a byte to a socket pair when it gives
input, takes a frame, asks for another frame size or goes, and so does a frame
once decoded: input leaves at once, also after a pause, while a page at rest
wakes the client about ten times a second, for what is due at a time. An error answer to an input request is logged once and leaves the
screencast as it is; an error answer to the screencast's own requests still
counts as a refusal. Input given while the client reconnects is dropped, not
replayed on the new connection, except a mouse release, also one whose
sending failed as the connection broke: the page keeps a button pressed
across the client's connections until it hears one.

### Bound native Policies

The Policies quick view shows the catalog's `role:reviewer` audience for the
review policy. Edits apply to new reviewer sessions. Core captures the policy
text for each independent review when it queues the request.
`policies::manage` puts an edit or version history in the open policy's
place beside the list (`reader::Text::Shown`), or across the whole reader
when the quick view is narrow; a list or audience choice goes through
`release_policy`, which closes an unchanged draft and asks to discard a
changed one. Restoring an earlier version opens the editor with its text and
saves it as any edit, replacing the current revision. Drafts
stay in the native multiline field in memory. Catalog polling cannot change
the revision an edit replaces. A conflict or unconfirmed save
reads the captured artifact's catalog metadata and exact snapshot again.
Matching text resolves an unconfirmed save. Otherwise the person must compare
the current text before another Save can replace it. History reads one page
at a time by exclusive cursor, displaying the author and date. Selecting a
revision reads its verified text in isolation.

Bound native Policies list the provider's catalog and retain each policy's catalog ID with its row. Shared bodies come from the exact immutable provider revision; a policy has no conversation. The base brief (and setup brief when present) remain provider-owned read-only previews; amendments are listed from `GET /api/amendments` and fetched on demand from `GET /api/amendments/{name}`. Catalog binding refusals invalidate the whole library; missing IDs cannot fall back to preview text or local paths. Reader completion tickets cancel closed openings and reject results after reopening the same path.

### Bound native Team

`desktop::views` owns Team, a quick view of the status row. Bound Team
takes members and live status from `LiveAgents` for the same profile identity
and connection key. Bound Team rows can open registration-pinned Agent cards
in a pane. Name-only terminal navigation and ambient tag-mutation commands
remain unavailable.

Team, Plans and agent cards send Start and Resume with `wait: true` so Core
can report why the CLI exited before coming online. An offline
roster entry alone cannot explain a launch failure. The navigation panel's agent
menu and a stopped agent's pane do the same. Core then answers only once the CLI is at
its prompt, asks a person something, exits or runs out of time, a minute by default. So
the pane opens as soon as the roster lists the agent running, and with the answer only
if that comes first.

Core can take minutes to answer a start, stop, restart or removal. Each one
runs on its own thread through `views::apart` so waiting for Core leaves GPUI's
shared workers available. This covers Team, Plans, agent cards, the navigation
panel menu, terminal panes, **Restart now** in Access and Usage, and an agent
started from its profile's page. That start can take longest, since Core may
check out a repository first. In Usage the same thread checks the current
account selection before asking for the restart. Removing an account has its own
thread too, since Core checks and deletes the login on its machine first; other
account changes stay on GPUI's background executor. A revoke or bulk edit in Access can stop agents, so
each has its own thread too. Access sends its other changes on the executor.
`TeamAgentAction::dispatch` sends the result and reply time together.

`views::team_notices` holds what Team and Plans say of a start, stop or restart: a line for
each agent, by its registration, or by its name where none is known. Each pane
allows one request per name at a time, and a stop beside a start (see below), even if the
person closes the line. The answer updates only that name's pending line for the same
request. Closing it leaves no line
to update or restart to look up. A read of the roster
takes away the line that a start left once the agent runs (`LiveAgents::known`: online, not
stale, no silence), that of a stop that worked once it knows the agent's state, and any line
whose agent it no longer lists under that name, so also that of a stopped agent that was
renamed. The exception is a `409 registration_changed` refusal. It keeps the
registration for dismissal on the card and stays across roster reads until
dismissed or replaced by another action on that name or the same registration
under a new name, which takes the place of every such line it is about.
A restart's line keeps the number that Core answered with. While the pane
tracks that number, including during the history lookup, Team hides both Restart
choices for that agent and ignores a Restart from an earlier menu. A restart
listed only in the roster leaves both choices available. The roster lists a
restart only while it is under way, and one that failed can leave the old session running, so
once a read no longer lists that number the pane asks Core how it ended
(`Connection::agent_restart`), one question at a time: the line goes when it worked, and says
Core's reason when it failed. Without an answer, or while it is still pending, the next read
that begins after that asks again. Where Core no longer keeps the restart, its line goes as
that of a start does; an answer without a number asks nothing, and its line stays. Only a
read that was asked for after the action's answer counts, since an earlier one can show how
the agent was before. Every read is looked at, also one that changes nothing, and a start
that has its answer asks for one at once (`LiveAgents::read_now`). The lines stand in a box
of at most two fifths of the view, so that many leave the list its room. It scrolls to an
agent's line when something is asked for that agent, when the answer comes, and when its
line turns into why a restart failed.

The navigation panel's agent menu allows one start, stop or restart at a time
per profile ID and agent name in a window, but for a stop during a start. The menu and its press handler
check the same key across fresh connections. A menu opened while the key is
pending only opens the terminal, or stops an agent that still starts, and closes with
the answer, since what it shows is from before. A start that Core takes, which it says at the CLI's prompt, at a
question or when its own wait ends, leaves no line. Any other answer names the agent
and its profile: by then the status row can speak of another. Opening another library
clears the pending actions. Core holds the agent's lock until a start's CLI is at its
prompt or has exited, and a stop sent meanwhile waits for that lock. So the agent menu,
Team and the card let a stop join a start that is out, and nothing else
(`views/in_flight.rs`). Only once the roster lists the agent running (`LiveAgents::runs`)
that did not run as its start was asked for, though: each request has a thread of its
own, and until then the stop could reach Core first. That holds for asking: a question
on screen can be answered whatever the roster says since. The stop takes the place of the start in what is said, whichever is answered
first. A menu opened once the agent ran stays open if the start worked. A late reply checks
`library_generation` before releasing the key or showing a notice, since the new library
can use the same profile.

A restart from the navigation panel's agent menu is followed by its number too, but
not through the roster, since another workspace's may be shown by then. The window
keeps each one (`Browser::under_way`) and asks Core's history every five seconds over
the connection that the restart was asked through, for as long as Core lists it as
pending. The status row's words come from the newest one kept, as it is drawn, so they name
the profile once another workspace is shown. A notice that comes later stands before
them, while asking for a start, stop or restart takes away the one said before. A start
or stop stands in the same list until Core answers it, a start with words of its own
once that takes long, so none changes the line of another. Core soon answers these two,
so their words also stand before an older error or presence notice, a restart's behind
them. A failure becomes a notice, always with the
profile's name. The window checks for an
outstanding menu action when each history read returns. While a start, stop
or restart for that profile and agent awaits a reply, the window ignores
the read, including any error. Once Core takes the next
restart and returns its number, the window drops the earlier one. If Core
refuses or the outcome is unknown, the window shows that reply and asks again
about the earlier restart on the next round. A fresh failure can then replace
the reply. A restart that worked or is no longer kept there says nothing.
After 24 consecutive failed reads, a notice says that the restart could not be
confirmed, unless another message is shown or something else is still under way.
Opening another library ends the asking.

An agent card follows Start, Resume, Stop and Restart through the same roster
observer and looks up numbered restarts in the same history. Dismissing the line,
choosing Refresh or asking for something else ends tracking. An automatic reread of
the card leaves the line in place, and so does Refresh while a request waits for
Core's answer. The answer needs a line to go to: after a dismissal it says nothing.
What came of stopping a background run has a line of its own (`Card::run_notice`), so
neither answer takes the other's place.

### Runtime accounts

`roster::profiles::runtime_accounts` reads one machine's runtime accounts
(`GET /api/runtime-accounts?machine=`): each CLI's subscription logins,
what is left of their session and weekly quota, and which account every
agent uses. Core owns all of it, including quota measurement and restarts;
the app keeps no copy beyond the last snapshot it shows. Every change names the snapshot's
`config_revision`, so Core refuses one drawn up against an older state,
and carries a fresh request ID so a retry is not applied twice.

`desktop::views::accounts` draws the Usage view's Accounts and Agents tabs
for the bound profile. The connection carries its entry’s display name for
the header. Settings → Profiles opens Accounts through Open Usage or
Agents through Assign accounts. Both preserve the requested tab while
waiting for a workspace to save or connect. Each machine and runtime has
one configured default. The Agents tab groups the selected machine's
agents under their CLI and its default account. A CLI with accounts
but no agents still offers the default selector. The binding write names
a registration and runtime. An explicit ID stays fixed even if it matches
the default. A null account clears the pin. Core chooses what follows.

In contract version 3 each pool includes nullable `auto_switch` and
`last_default_switch`. `runtime_accounts::switching` reads them together.
Missing keys leave switching unavailable. Only the Usage worker calls
`Connection::usage_accounts`. On the home it checks the verified
`default_account_switch_v1` flag. On a joined machine it checks
`GET /api/profile/home` once for all pools in the read. A missing token
or failed lookup hides the setting and leaves the accounts usable. The
next read checks again, even at the same snapshot revision.

On Accounts, a CLI with quota readings and at least two accounts offers
the owner a percentage. `PUT /api/runtime-accounts/auto-switch/{runtime}?machine=ID`
sends `used_pct` and the displayed `config_revision` as `expected_revision`.
DELETE sends the revision in the query and no body. Both return
`{revision, config_revision}` and use the same pending write and refusal
handling as Make default. An offline machine shows the cached threshold
with its offline notice. A top-level orchestrator can also read accounts
and make one the default.

The home picks the least used eligible account and reports it in
`next_account_id`, null when none has room. An `account.changed` event
with `change: default_switched` carries the new and previous account IDs.
Usage rereads the snapshot as for other changes, including the last
switch's time and the threshold or actor. Accounts hides an owner change
only while `auto_switch` is null. The app checks usage only for
the warning beside a manual default choice on either tab. It checks
active account-wide windows, or all groups where the provider names no
account-wide group, ignoring disabled and reset windows. No change of
default asks an agent to restart.

On each binding, `next_account_source` can be `pin`, `swarm_initiator` or
`default`. For inheritance, `next_account_from` identifies the initiator by
`registration_id` and `agent`. The row names that agent and the account
from `next_account_id`. The row marks a pending account change only when
the next account differs from the running one.
For a reported pin the menu offers to clear it without predicting the
result. Without a recognized source or an explicit pin, the row shows
**Source unknown** and the account Core names for the next start.

The Agents tab says the two execution modes share the same list only
when the machine shown has a snapshot in which every runtime with
agents reports `capabilities.managed` with both `sandboxed` and `unsandboxed`
in `managed_modes`; a machine that never answered withholds it. A binding's
`mode` is the one its agent starts in next. `live_mode` and
`mode_pending_until_restart` are optional there: a Core that sends neither
leaves the agent's row saying `mode` alone, which in that Core is the
running session's. Where sent, `live_mode` is the
running session's (null while it does not run; any other value this version
can't read is a mode not known, never a session that does not run), and
`mode_pending_until_restart` says the two differ. A pending change whose
running mode is not known is shown as that, with a plain shield, rather than
as the mode set. Core carries the same three on each `GET /api/agents` item,
the agent's card and its access record, and `profiles::access::Confinement`
reads them one way for the pane header's shield, the card's Mode fact, the
Runs row and the tooltip of an agent's row on the Agents tab. What an agent's running session
can reach, such as whether a dropped file is uploaded or read in place, goes
by `Confinement::for_files()`, not by the mode it starts in next: the running
mode, and sandboxed whenever that is not known for sure (a `live_mode` this
version does not know, or a pending change with no running mode named), so
only a session known to be unsandboxed is handed a local path. An upload goes by
the agent's name, so nothing is taken while the roster lists another agent under it,
or the agent on another machine than the session the file was dropped on. Assignment follows `capabilities.pin`
independently of launch support. A running account comes from the verified
binding, never from its next selection.
The local machine (`installation_id`) is always listed. Failed reads of
`GET /api/profile/machines` leave the last list and selection in place with
a retry action. One machine is shown at a time, chosen in the Usage header
(`Pane::machine_select`, drawn by `views::usage`'s toolbar), and both tabs
follow it; every online machine is still read, for the menu's counts and the
alerts. Usage polls every 10 seconds while shown. The stream at
`GET /api/stream?kinds=account.changed,account.alert,resync`
(`runtime_accounts::ACCOUNTS_STREAM_PATH`) announces snapshot changes
and carries each alert in full when it begins, is dismissed or ends.
Closing Usage stops its stream thread but keeps the pane. A
snapshot of another schema or naming another machine is refused. A read
behind an announced revision is made again up to five times a second
apart; after that the view stays stale, its controls held, until a later
read reaches the revision.

Core expires allowance windows independently. A retained reading with
`fresh: false` and unknown health is shown as last known, with `observed_at`
in the detail. Its percentage cannot trigger an attention badge. Per-agent
attribution comes separately from `usage_coverage` and `usage_by_agent`.

A refusal is shown as Core's own message, and a change whose outcome is
unknown (no answer, an unreadable answer, or a 5xx other than Core's
explained 503) says so and shows what Core holds now. After a change Core
made, the controls wait until a snapshot shows its revision; a removal,
which returns none, waits until the account is gone from a configuration
after the one it named. Restart now is offered only where the CLI runs
the agent's mode on Core's accounts, and sends the registration, CLI, mode
and next account shown (`expected_*` on `POST /api/agents/{name}/restart`),
so Core refuses it with `409 stale_selection` once any moved; it is never
sent again without them. A restart Core took is held by the ID it returned,
with no second Restart now, until the agent's restart history
(`GET /api/agents/{name}/restarts`) says it completed or failed. The reader
starts at `cursor=start`, follows older pages until it finds or passes the
ID, and halves the page size at the same cursor if a reply exceeds 1 MiB.
With a cursor, only a page object can establish a restart's outcome.

Signing in (`desktop::views::accounts::sign_in`) is offered where a CLI's
`capabilities.sign_in` is set, and signing in to a kept account again
where `capabilities.renew.supported` is set too (never decided by CLI
name); `renew` is an object, with the `reason` it can't be done (such as
`renew_unsupported` or `confinement_unavailable`, which explains that the
machine can't isolate the sign-in), and any other shape fails the read.
**Refresh** calls `POST /api/runtime-accounts/refresh` to ask Core to check
the machine's accounts with their providers (reusing recent readings) and
rereads the snapshot. The refresh reply must name the revision to wait for.
If the Usage header showed a refresh in progress,
the final read for that machine clears the indicator even when the snapshot
is unchanged. A background read with no visible change skips the redraw.
Each account carries the `origin` it was first signed
in to from (`usage`, `terminal`, `pane` or `migrated`). An
`account.changed` event may originate from Usage, a terminal or a pane
(including a sign-in inside an agent's own CLI), and carries optional
`origin`, `change`, `outcome`, `registration_id` and `previous_account_id`;
`kind`, `origin`, `change` and `outcome` all tolerate open text (`String`
or `#[serde(other)] Unknown`) so unknown values never break the page.
While Usage is visible the app reads a listed machine's snapshot again on
any event at a newer revision than it holds, whatever the event says, and
skips an older one; hidden, it reads in full once shown. An `account.changed` event never closes or completes an open sign-in dialog.
A CLI missing on a machine is installed by Core there, never by the app, which
names the CLI alone: `POST /api/runtime-accounts/install?machine=&runtime=`,
offered where `capabilities.install.supported` is set. Core's answer gives the
`revision` from which the snapshot shows it in the CLI's `install` (`running`, or
`failed` with `reason` and `detail`; none once the CLI is there or nothing was
tried). Until a read has reached that revision, the dialog itself says that it
runs, and the pane holds the machine's controls and reads on, as after an event,
also where the dialog was closed or on another machine before Core answered.
First-run setup, which may have no Core yet, runs the installers itself
(`onboarding::install::tool`).
Usage derives its display copy from the snapshot alone
(`views::accounts::words`): an account not added in Usage says where it
came from beside its machine; a signed-out account that can't be signed in
to again leads with `renew.reason`; and under a CLI's accounts,
`pool_notes` follows Core's reason with what `confinement_reason`,
`opencode_unconfined` and `caveats` say of running it there. A caveat this
version does not know says nothing. The Accounts tab draws every quota group
of an account as a line (`words::lines`): the group's window under a day in
the session column, its longer one in the week column, and the date the line
works again, which is none while a spent window has no reset or the provider
has stopped the account with nothing spent on that line. Whether an account
needs attention, and what a pane's badge says, reads one window
(`words::tightest`): its `default` quota group, or without one the
first group that isn't low; another group that is low is said apart there
(`words::scoped`), and an alert's `group_id` is named from the machine's
snapshot. A missing `groups` list leaves usage unavailable. An empty list
means no windows were reported if `observed_at` is set. The first group's
summary fields cannot establish an allowance on their own.
Core counts usage by registration and mode; `words::shares` sums
the modes, so an agent is listed once. Above those notes Usage says what a
CLI still needs before Core keeps an account for all its agents on the
machine, from the read-only `GET /api/profile/auth-migration`
(`Connection::auth_migration`), whose entries cover every machine of the
profile, online or not. Core takes over no login a CLI had on a machine:
`user_action` `sign_in_once` means the CLI's agents there have no account
of Core's, so Usage asks for one sign-in and says whether they keep
working until then; `pending` means its accounts work and Core has not
confirmed who each is signed in as, either because older ones lack it,
which `agent-interface runtimes migrate-sign-ins --apply` on that machine
records and waiting does not, or because the machine has not reported;
`migrated` and `none` say nothing. Its states and actions are closed sets,
so an answer with any other is not read. The route is required: a read
that fails for any reason drops what was last said and shows one notice
with Retry, never an old sign-in prompt. It is read as the view is shown
and on each poll while it is, after a sign-in, on an `account.changed`
event of kind `slot` and on a resync. Reads are one at a time, and one
asked for again before it answered, because something changed, is not
shown, so an answer from before a sign-in can't bring its prompt back; its
failure still is. Polling lets an outstanding read of sign-in needs or
alerts finish, even when the read takes longer than the poll interval.

The roster reads account alerts in `runtime_accounts::alerts`.
`GET /api/runtime-accounts/attention` counts the
accounts in trouble machine by machine, with whether each machine is
connected, and `GET /api/runtime-accounts/alerts` lists each one with its
account, CLI and the agents on it. An alert is the home's own record: one
about a machine that is away is `stale` and can still be dismissed with
`POST /api/runtime-accounts/alerts/{id}/dismiss`. A kind or state this
version does not know reads as unknown, never as one it does.
Usage shows the alerts that stand in a strip over both tabs, each with
Dismiss where Core lets it be dismissed. It reads them as the view is
shown, on each poll and on a resync, and between reads takes each
`account.alert` as sent: one that stands is held under its ID, and one
dismissed, ended or in a state not known is let go. Reads are one at a
time, and one overtaken by the stream or by a dismissal is not shown. A
read that fails keeps the alerts last held; a dismissal Core did not
confirm leaves its alert and says so.

An alert can change a machine's attention count without changing its
accounts revision. When the stream, a dismissal or a fresh list changes
its alerts, Usage reads that machine again. It retries on each poll until
a read requested after the change succeeds or the machine leaves the
profile. A pending change or dismissal keeps the pane through a profile
switch. An offline machine's accounts and agents are read-only.

On another machine, both enrollment
and renewal also require the target runtime's explicit `remote_sign_in`
capability (never decided by CLI name); a peer without it signs in or renews
only on its own machine, and an `out_of_band_unsupported` refusal directs
the owner to sign in on that named machine. Missing or malformed capabilities leave remote
sign-in disabled. Each operation uses the bound profile connection and
selected machine ID. Remote prompts follow Core's `next_action` and
`code_format` (`code_with_state` or `code_or_callback_url`) without
assuming which CLIs support remote sign-in. Clipboard access for remote
flows requires an explicit copy or paste. Core keeps the resulting login on
the target machine.

The dialog starts Core's sign-in
(`POST /api/runtime-accounts/sign-ins`, `surface` `usage`), opens its
`https` page once, and reads it every second until it ends. It sends no
label: Core names a new account after its CLI, and the owner renames it in
Usage. That route only adds accounts. Signing in to a kept account again
has its own: `POST /api/runtime-accounts/{id}/renew` with `{}`, read at
`GET /api/runtime-accounts/{id}/renew/{sign_in_id}` under the account it
was started for; its code and its cancel go to the sign-in's ordinary
routes, and a start whose answer was lost is looked for under that account
among the machine's sign-ins. Running agents never block sign-in or renewal.
Replies for both local and remote sign-ins must pass `matches_target`
(matching machine, CLI, non-empty sign-in ID, exact `registration_id`
binding—absent on Usage flows and matching the confirmed registration on
pane flows—expected account and prior account, and non-extending deadlines:
exact remotely, equal or earlier locally). Terminal results ignore late
reads. Only an explicit Usage **Add account** (`outcome` `added` or absent)
proceeds to **Who uses it?**. A renewal ending `renewed` stays in the result
view confirming the renewal without claiming running agents already use it.
A Usage renewal ending `different_identity` stays in the result view without
a picker or implicit move, naming the signed-in account and stating the
prior account is unchanged and no agents moved (with account labels looked
up strictly within `(machine, runtime)` and falling back to "another
account", never raw IDs). Failures show their own plain messages
(`identity_unrecorded` directs adding as a new account; `verification_failed`
on a renewal shows Core's message as it is, then that the previous login is
still saved; `out_of_band_unsupported` names the target machine). An uncertain
result (`error.code == "outcome_unknown"` or `SignedIn` with an error or
an unknown or incompatible outcome) uses a single unconfirmed result view
that refreshes accounts once without selecting an account or showing
success; nonterminal `outcome_unknown` keeps polling the same sign-in ID
while holding challenge actions and preserving deduplication guards and
drafts (leaving Cancel/Close available). On real ends, local deadline
expiry, and close, the dialog drops its own copies of ephemeral challenge
fields (`url`, `user_code`, `plans`, `copied`, `clipboard`, `opened`, `picked`,
`draft`, and any open code field) and calls `Selection::forget` on its
selection cache without touching the OS clipboard; GPUI's last frame can
still retain rendered text until the next redraw. A hidden dialog stops polling at expiry and
resumes when Usage is shown. Local prompts come only from the sign-in's
`next_action`, `state`, `code_format` and `error`, never from the CLI's
name. For `enter_on_site` an active, visible dialog copies the device code
once per new code before opening the browser. The owner can copy the code
again from the dialog. For `paste_into_app` it takes a code typed, or offers
a clipboard change made since the step showed (never what the clipboard held
before), reading the clipboard only while its window is active and Usage is
shown, so a code copied on the provider's page is offered on return. Only
one word is offered, and where Core hints a `code_format` only text of that
shape (`code_with_state`: printable ASCII with one `#` and text on both
sides; `code_or_callback_url`: printable ASCII); an unknown format is no
hint, and Core still judges the code. It sends a code only on the owner's
confirmation; Core's `422 invalid_request` for a code of the wrong shape
shows as a note and keeps the step open to paste again. If Core may have
accepted the code or no longer expects one, the dialog hides the challenge
until the next successful read without clearing browser/clipboard
deduplication guards.

After the code Core can ask which of the account's plans to use: the sign-in
is `waiting` again, with `next_action` `choose_plan`, no page and a list of
`plans`. Core asks only in a sign-in whose start says `choose_plan`, which the
app sends only where Core says it can: `plan_choice` among the CLI's
capabilities on the machine for a new sign-in and a renewal, and in the
agent's account for its own. Otherwise the app omits `choose_plan`.
`sign_in/plan.rs` draws the question, takes its
keys (`Dialog::key`, from both places that show the dialog) and sends the
number chosen to `POST /api/runtime-accounts/sign-ins/{id}/plan`, once. After
a lost answer or a 409 nothing is sent until a read says where the sign-in
stands; if Core still asks, the owner chooses anew. A 422 takes the choice
back and leaves the question. On another machine the plans are held back
while it can't be reached, and the choice made stays for when it can. The
question is a sign-in waiting for the owner: closing the dialog or quitting
cancels it, while one whose choice was sent is left to finish on quitting, as
after a code.

A renewal whose answer was lost, or refused as
`sign_in_running`, picks up that same account's non-pane sign-in
(`registration_id` absent, matching ID, runtime, machine and account) from
the machine's list instead of starting another; a new account's never takes
one up, since nothing ties a running one to the dialog. Past its
`expires_at`, a sign-in's page and code are cleared and no longer offered.
Closing cancels one under way; when Core can't confirm the cancel, closing
again leaves it to expire. A sign-in Core no longer knows (404) ends the
dialog. An account a confirmed sign-in made is selected once a read has it.

A pane's account badge (`views::accounts::pane_account`) offers **Sign in**
when the agent's account is signed out and its CLI can renew there, or when
the agent has no account, no pin, and its CLI keeps none on the machine yet
but can be signed in to. It is a convenience that never stands in for the
CLI's own login in the terminal. The button opens Usage's Accounts tab on
the agent's machine and the same dialog (`Dialog::for_agent`), which first
reads `GET /api/agents/{name}/account`: `409 pin_unavailable` shows Core's
message and points to the agent's pin in Usage › Agents; `running_agents` is
informational only and never blocks or delays starting. When `other_agents`
is empty, the sign-in starts immediately; otherwise `other_agents` are named
before starting (noting that a different account moves only this agent), and
the owner goes on from there. Core chooses the account by the agent's name
when `POST /api/agents/{name}/sign-in` starts it, with nothing in it but
`choose_plan` where that holds: the agent's own
again, or its CLI's first on the machine. Going on reads the account again
and starts only when the registration, machine, CLI, account and
`other_agents` match what was shown; otherwise it shows what holds now. The
reply is checked the same way, including requiring a matching non-empty
`registration_id`, before any page or code is shown: one for another account
or other agents is not followed and is cancelled on the machine and under
the ID its own reply gives, which need not be the machine confirmed. The
dialog says whether Core confirmed that; when the cancel fails, or the
reply names no machine, it says the sign-in may run until it expires, and
either way it starts no other. The account shown is named from the
machine's accounts (scoped to its CLI) each time the pane reads them, with
a friendly fallback until read. A read that fails says so as a read, since
nothing was written; `pin_unavailable` points to the pin from the start as
well, and `out_of_band_unsupported` names the target machine. The sign-in is
read, given its code and cancelled on the ordinary
`/api/runtime-accounts/sign-ins/{id}` routes of the agent's machine, never
under the renew route, and a start is never repeated. A first account
(`added`) stays in the result view confirming it is the CLI's default on
that machine without **Who uses it?**. A pane renewal (`renewed`) confirms
the renewal. A pane `different_identity` stays in the result view stating
only that agent changed (omitting the prior account if `previous_account_id`
is absent and rejecting a conflicting one), that the CLI default is
unchanged, and reporting the `session` outcome (`restarted`, `waiting`,
`failed` with `session_reason` or a plain fallback, or unconfirmed when
missing or unknown). The view has no token or cost table: Usage is accounts
and agents only. An agent's card still shows that agent's own token usage
from `GET /api/usage`.

The status row's counts read the same snapshot, for the machine the shown
workspace's profile is bound to, every 30 seconds while the window shows,
whether or not the row shows Usage, and at once on an `account.changed`
event for that machine past the revision read (or a resync); a read behind
the announced revision is made again up to five times a second apart
(while the window shows), and
one older than the snapshot shown is ignored, as in Usage. That stream's
thread runs for as long as the counts follow the profile, so a pane's
account follows a restart onto another account within a read. Its Usage dot is Core's own
count, `GET /api/runtime-accounts/attention` summed over the machines it
says are connected, read with the snapshot and again at once on each
`account.alert`; a count that can't be read stands as it was, and opening
Usage does not clear it.
Local panes use the snapshot for their account badges. For other machines the
window keeps one reader per host with a visible agent pane, for that pane's
badge alone: no machine's snapshot is counted. A reader reads on
first display, every 30 seconds and on changes from the same stream.
An announced newer revision hides the old badge while the reader catches
up with the same five short retries. An older reply cannot replace a newer one.
Hiding the window drops every reader and snapshot; hiding the last pane for a
host drops its reader.
Each badge follows the binding
for the agent's registration and CLI, by its `effective_account_id` (the
account its running launch was verified on, never the default or the next
account). An agent Core has confirmed no account for shows none. A failed read hides that machine's badges because
the agents may have moved; the dot's count is read apart from it and stands.

### Pro

Agent Interface Core holds the Pro licence and enforces every limit; the app has no
gating logic and keeps no Pro state of its own. It speaks to Agent Interface Core
through the `agent-interface` command line, as for other machine-level work:
`agent-interface pro status --json` for the plan, `pro login start`, `status`,
`complete` and `cancel` to sign in on the website, and `pro forget` for the
account. The roster crate's `pro` module reads the status, login start and
login status bodies and the refusal body (`{"detail": {"code", "feature",
...}}`, also a failed login's `error`) into types,
and the screens key what they show off the refusal's code and feature. Only for
a code the app does not know do they show Agent Interface Core's own message. The
command runner in `crates/app/src/profiles.rs` reads stdout to the end on a
non-zero exit, so a refused command's body reaches the app; every other
caller still treats any non-zero exit as a failure.

Agent Interface Core owns the whole browser sign-in: the PKCE exchange, its loopback
listener and storing the licence. The app registers no URL scheme and holds no
secret. One app-wide `pro::Session` (`crates/app/src/desktop/pro.rs`), made on
first use, holds the plan Agent Interface Core last reported, the one sign-in and
the action a person reached for before they had Pro; nothing of it is
written to disk. It reads the plan when the app opens and every six hours in
the background, when Settings › Pro is shown again, and after every sign-in. A sign-in
runs `pro login start`, opens the returned page in the browser and asks `pro
login status ID` once a second, on a task the session owns, until the login
completes, fails, expires or is cancelled, or Agent Interface Core refuses the poll.
A state it doesn't know, a body it can't read, or a poll that fails without a
refusal, such as one that times out or finds the service unreachable, keeps it
polling. Dropping the login, by **Cancel** or a new sign-in, stops polling and
sends `pro login cancel ID` in the background, unless the login already ended.
A one-time code pasted from the website goes to `pro login complete ID
--code-stdin` on stdin, never in arguments, notes or logs; one accepted after
the poll saw the login fail still signs in.

Every surface that reaches a Pro feature draws `pro::card` from that session:
the Connections request popover, New profile, Settings › Profiles and the
profile picker, a profile's Machines, Join a profile, the Share menu and
Settings › Pro. A surface holds its action under a key naming it and its
entity (such as `connect:…`, `new-profile:…`, `machines:…`, `picker:…`, `share:…`); the session keeps
one held action at a time and emits `Resume(key)` once Pro is on, and the
surface that holds that key carries its action on, such as sending the held
Connections request or creating the held profile. A surface that closed
meanwhile finds the action ready for one click when it reopens. A surface
dropped (another Settings tab, its pane or window closed) lets go of what it
holds through `pro::drop_held` on release, so the session never waits on an
action nothing can carry on; a sign-in under way goes on. The profile picker
and Settings › Profiles › Join a profile are the exceptions: dropped, they
cancel the sign-in too through `pro::let_go`. A surface holds before asking when the plan's reported limit already allows no more
(`pro::one_profile`, `pro::one_machine`), and otherwise when Agent Interface Core
refuses with `pro_required`; the app reads the limits Agent Interface Core reports
and never works one out. A refusal over the profile's socket with that code
reads as the feature's sentence (`AddError::NeedsPro(feature)` in the roster
crate) instead of the service's own message. A sign-in under way does not
keep Settings open, as it belongs to the session, not to a page.

`agent-interface profiles list --json` lists a profile kept but not served without Pro
as `state: inactive` with code `pro_required`; the app shows it as
`State::Locked`, not as failed or unknown, and choosing it in the picker opens
its Pro card. The workspace banner (`pro/banner.rs`) shows in Pro's last 7
days, when Pro ended while the app ran or ended today, and for a few seconds
after Pro was kept or came back; closing it lasts until the phase or the day
count moves. Its **Keep Pro** or **Renew Pro** signs in in place through the
session. Both are offered only while `billing_open` in the status is true; a
missing one counts as false, and then Pro that is on has no such button and Pro
that ended has **Sign in** (`renew_label` in `pro.rs`). An Agent Interface Core without the `pro` commands, or none, shows no banner
and a Pro page that says so.

The banner's field for a one-time code goes as its sign-in ends, often while
the rest of a code is still being typed. `desktop/ended_code.rs` then holds the
keys on a focus of its own, drawn in the window's body wherever the banner is:
shortcuts work, and what is typed goes to no terminal that connects, no finder
and no field. A shortcut acts from it as from the panel, and a press moves the
keys as it does from anywhere else. What happens by itself takes them neither
from the field nor from there: a terminal that connects, or New profile as its
agent is up, which closes and goes to the agent.

### Joining a profile from this machine

Settings › Profiles › Join a profile (`crates/app/src/desktop/profile_join.rs`)
adds this machine to a profile another machine is home to. First run shows the
same page, with its title and line (`profile_join/words.rs`) on the stage. The join itself runs
as `agent-interface setup` requests, which the roster crate's `profiles::setup::join`
module builds and reads: `join_profile` names the profile by a join code
(`{"by":"code","code":…}`), and
`cancel_join_profile` is the same request with only its action changed. The
request's ID is the join's ID on this machine: retries repeat the join request
under the same ID, while cancellation reuses that ID and fields with action
`cancel_join_profile`. A join from this page always carries `join.root`, the
folder the profile's work lives in on this machine, which every send of the
request repeats: the page suggests `agent-interface/<name>` in the home folder,
from the profile's name in the code (`named_in`, base64url of a JSON object with
`v` 2; a code of another form is sent as it is), until the person types or
chooses one, even the suggested one. A chosen folder whose path can't be sent
exactly (not UTF-8, a space at its end, a control character) is refused with a
note, as setup cuts the space around a root off. Core makes that folder before
it asks the profile's home. Beside each join it sends, the page asks `sandbox check --json`
(`Client::sandbox_check`, `profile_join/joined.rs`), which can take 15 seconds the first time, and the join
waits for none of it. First run stops at the joined page only where the answer is
in by then and something is missing; ready, no answer or a later one stop
nothing. The page shows the answer with `desktop/sandbox_help.rs`, as a new
profile's guide does, but under Open, which stays the main button: the help has a
button of its own there. Open waits for a restart of the service begun on this
page and for nothing else (`Pane::opens`): a workspace opened meanwhile can't
reach its profile, and doesn't try again by itself. Once Core serves the profile
here, and unless first run goes on, its service is asked for `cannot_confine`
too, over a connection made for that question. Core
refuses a join over a root with the result codes `dedicated_root_required`
(`data.profile` is the profile that lacks one on `data.machine_name`, or null
when it is the joined profile here), `workspace_root_invalid` and
`core_internal_path`, each failed with `new_request`: the page asks for another
folder, in Core's own words where the root is invalid, or says where a root is missing, and starts the join anew under a new
ID with what was typed. In Settings the page also reads this machine's own `GET /api/profiles`
(`Machine::profiles`) and, where the one profile is `unused` and on the machine
user's accounts, offers to remove it (`profile_join/unused.rs`,
`DELETE /api/profiles/{id}`, up to two minutes). Where only something
that passes by itself stands in the way, the entry has `unused_but_for` instead, a
list of `terminal` and `busy`: the page says which, a terminal before busy, and
reads the list again only when asked (Look again). An entry with
neither reads as used, after one more look, and so does one where they are odd or a
code is unknown; a list that can't be read offers nothing. A 409 shows Core's sentences, a 404 means it is
gone, and any other answer is settled by the list, in a read that may take as long
as the removal: a profile being removed is listed as failed until its folder is set
aside, so that is followed for up to two minutes, gone is removed, and served is
kept. Meanwhile every window knows of the removal (`being_removed`): a workspace on
the profile and the profile picker say that it is being removed, not that it
failed, the workspace's menu offers no other profile for it, and one that is kept
is looked for again. What the
removal leaves is put right even where the page is gone by then
(`workspace_profiles/removed.rs`): its workspaces lose the profile and keep their
tabs, New profile's screens on it close, and first run goes back to its question.
For the default library `setup_core` is cleared before the removal is sent, so
closing Settings, or the next start, asks a computer that joined nothing, in
the window Settings was over last and in no other. A 409, or a join on that page, sets
it again. The
joined profile opens in the workspace the removed one left, bound as Choose
profile binds one. Where it can't be reached at that moment, the workspace gets it
by its ID alone and says why, with Retry connection, as any saved one; no other is
made beside it. Every open window of the library remembers which that was, for
Open and for a join from first run's question alike, but nothing is saved of it:
a join after a restart makes a workspace beside it. Where the app ends before the
workspace has lost the profile, it stays on one that is gone and offers **Change
profile…**, as any profile that can't be reached does. The app doesn't guess
from an empty list: it can't tell a removed profile from one of another Core
folder, or in a state it doesn't know.
Each result is read by its code, and its
`data` only as that code defines it; a fingerprint for another join, or a
cancellation of another request, poisons the run. The app's setup runner,
`execute` in `crates/app/src/profiles/setup.rs`, runs first-agent setup and
joins alike and checks the process's exit against the result's status.

The code approves the join. A join that names its profile without one stops once
for people, and the page handles that answer too: setup answers
`approval_required` with this machine's fingerprint (`SHA256:…`), which the page
shows while an approver on the profile checks it and decides; setup is asked
again for the answer. The page follows the join on this machine's own service,
reached through the roster crate's `joining` module at
`<Core folder>/service.sock`, the folder found as Agent Interface Core finds it
(`AGENT_INTERFACE_CORE_DIR`, else `XDG_DATA_HOME/agent-interface-core`, else
`~/.local/share/agent-interface-core`). Its routes name no profile, since none is joined
yet: its push stream's `join.progress` events, whose `waiting_for_approval`
step carries the fingerprint. The service
answers only its own user and refuses a caller inside an agent's terminal.

While a join waits for a person, the page follows `join.progress` on a thread
of its own and asks setup again when the join's step or exchange changes. A
change that arrives while a request runs is kept and asked about once it ends.
A broken stream asks once and is followed again after a growing wait, up to 30
seconds; with no service folder to follow, the page asks every five seconds. A
request that gets no answer is asked again five seconds later, since a step the
stream already showed is not shown again; a cancellation without one waits as
long whatever arrived while it ran. The page's line then says that this
machine hasn't joined yet, or that the join isn't cancelled yet, and that the app
keeps trying; the note under it has the reason. From Cancel until its answer the
line says that it cancels, whatever the join's own request still brings.
Where no login service can run, as in WSL without systemd, Core answers a join
with `service_unavailable` and `new_request`: nothing began, so the join ends
with Core's own sentence, which says how to start its service. For this
`action_required` result, **Start again** restores the unused code from the
page's memory alongside the folder. Only **Join** sends a new request, with a
fresh ID. If Cancel or Back was pressed before the answer came, there is
nothing to cancel and the code is not restored.
A Core older than `MINIMUM_CORE` (`core_service::too_old`, above) stops before
sending a fresh join too. The page then says that it is too old and neither
follows the join nor asks again by itself. Try again reads the login shell's PATH
anew (`probe::login_path`), keeps that PATH on the same Core executable
(`Client::with_path`), and re-checks its version with the refreshed PATH before
sending the same request. Meanwhile and before, Cancel, Back or closing the page
sends nothing. `Pane::sent` settles once whether the join goes out, by its worker
when the version was read or by the person who gives it up before that. Once it may
have reached Core, the version is not checked again: the join is followed and
cancelled whatever Core is there by then.
Every update a worker sends carries the search or join it belongs to, so a
result of one the page has left changes nothing.

Cancel, and Back while a join is in progress, record that the person gave the
join up: every later ask is `cancel_join_profile` until it is answered, and
Back leaves once it is, unless the join completed first, which the page then
shows; Back again leaves at once. After a cancellation that came back without an
answer, however it was asked for, one Back leaves, and the note says so: the join
is given up in the background, as for a page that closed. Esc goes
back only once no join is in progress, and never closes Settings over one: nor
does a press outside Settings, Close, or Settings moving to another window.
A page closed with a join in progress, by Back again, another Settings tab,
Settings' close button or the window, sends the cancellation from a thread of
its own a few times, and quitting waits for the first attempt (below). After a
broken stream, the page asks again once
it follows the stream anew, since a service that restarted reports nothing about a join it forgot. The join keeps no record
across restarts: one left behind lapses at its deadline. The page asks for
nothing on the local network.

### What quitting gives up

A join, an account's sign-in and a sign-in to Pro wait for a person, so one
nobody is left to finish is cancelled at Core: once, also when the app quits,
which waits for that up to three seconds, for everything together
(`desktop/giving_up.rs`). What it waits for is counted, from before a request
is sent: a start in flight, and the first attempt of a cancel. With nothing
counted, quitting waits for nothing.

The answer to a start goes through one lock (`Reply`) before the interface
hears of it. The interface takes it over there, or it is given up there, by
Cancel, by the dialog that goes or by quitting; then it is cancelled, by the
thread that asked if Core had not answered yet, and nothing comes of it.
Whether an answer is ours to cancel is decided by the thread that asked, as
before: not a renewal found again after a lost reply, nor one that no longer
waits. The page, the dialogs and Pro's session say what they give up
(`on_quit`): one `on_app_quit` hook asks them all, then waits. A sign-in whose
code was given, or is being checked, is left to finish.

### Where profile terminals start

A served profile's page in Settings › Profiles has a section **Folder for this
profile's work**
(`crates/app/src/desktop/profile_management/terminals.rs`), read through the
roster crate's `profiles::workspace` module. It shows `GET
/api/profile/workspace-roots` (`{revision, workspace_mode, roots}`, one entry
per machine with its `root`, whether one is required and why, and a folder
Core suggests): a Dedicated profile's new terminals start in the root of the
machine they are on (the home folder while it has none or its folder is
missing), and the section shows the root of every machine of the profile, this
one first, and sets any of them, so a server with nobody at its screen needs no
command line; the machine must be connected. The page ties it to **Machines**:
a list read again there (`Listed`) reads the folders again, and a folder
changed here (`Folders`) updates the warning beside a join code. The module also checks a
root before it is set (`POST /api/profile/workspace-roots/preflight` with
`{machine_id, root}`: whether the folder exists or can be made, the agents,
grants and settings it would leave outside with the answers Core takes for
each, and other profiles' roots it overlaps) and sets it (`POST
/api/profile/workspace-roots` with the checked `revision` and one answer per
conflict; `preflight_stale` means check again, as does any failure, since
Core applies the answers one by one). Choosing a different root is an answer
made in the app, never sent. A machine's **Set the folder** or **Change** opens
a field holding its root, or the folder Core suggests; what Core
said of a folder stands until the field holds another, and a reply for a
folder the field has left is dropped. No answer is picked for the person, and
the root can be set once Core said `ok`, or the folder exists or can be made,
nothing overlaps and every conflict has an answer Core takes. After a failed
set the section checks the folder and reads the roots again, keeping each
answer Core still offers for the same conflict. **Use Flexible**, offered on a
Dedicated profile while no machine's entry says `root_required`, sends `PUT
/api/profile/workspace-roots` with `{"mode": "flexible", "machine": null,
"root": null}` after a confirmation and shows the roots Core answers with;
Core's refusal is shown in its words. Where new terminals start is not set
here: a Dedicated profile's start in the machine's root, and a Flexible
profile's in the machine's own `shell_directory` (below) or, with none, the
folder its agents share, and in the home folder where that folder is missing
or the machine has no agents or no folder they share under it, which the
section says and points to Machines for. A new profile terminal asks Core for its shell with no folder, so Core's
order applies; a split passes its pane's folder, which wins, unless that folder
is `/` (the placeholder a new pane saves), so the section says a split
usually keeps it. The pane header shows where each started.

### A machine's own settings

Each machine row of the Machines section opens that machine's settings
(`profile_management/machines/settings.rs`, over the roster crate's
`profiles::machine_settings`): `GET /api/config/machines/{machine_id}` reads
`toolchains` (`detected`, the folders the machine found with a `label` and
whether each is `enabled`; `custom`; `disabled`, the found ones turned off,
kept when no longer found; and `unverified` with a reason when the machine
could not be asked, `detected` then being empty), `writable_dirs` (each with the `validation` its machine
gave: `ok`, `refused` or `unverified`, with a reason), `shell_directory`
(null when Core picks) and `opencode_unconfined` (the owner's choice to run
OpenCode unsandboxed where the machine can't sandbox it; always given, and
settings without it are not read), with a `revision` and whether this caller may change
them (`editable`). They are read only whole, as those of the machine asked
for, with `scope` `machine` and `contract_version` 1: a change is drawn up
from them, so a part left out is never filled in. A machine never changed answers with empty settings; a
`404` coded `not_found` is a machine that is not the profile's, and any other
`404` a Core without machine settings, and each is said as that. A change is one `PUT` of all of them with
`expected_revision`, its `toolchains` holding only `custom` and `disabled`
(Core refuses `detected` there; a found folder is turned off or on by its
path in `disabled`), so adding a folder sends the rest as read.
`opencode_unconfined` is the one part left out unless it is the change:
omitted, Core keeps what it holds, so no other save turns it off. Whether
the listener OpenCode then opens could be checked is not a refusal of the
`PUT`; the machine reports it as `capabilities.opencode_unconfined.state`
in its accounts, which Usage words. Core refuses
a whole change for one folder it doesn't take, so removals are marked in the
card and sent together by their own action, and no other change carries the
marks: each sends only its own. The one exception is chosen by the person:
removing the marked folders and clearing `shell_directory` in one `PUT`, for
when Core refuses both a listed folder and the starting folder. An
answer is taken only by the opening of the card that asked, one field is open
at a time, and nothing is sent of settings shown as not `editable`.
`409 stale_revision` carries `current_settings`, which replace what is shown
beside any folder still typed, and nothing is sent again; when it carries
none that can be read, or the answer was lost, the settings are read again,
and stale settings that can't be read again are no longer shown and take no
change, with what was typed and marked kept for when they are read again. Any other refusal
(`invalid_request` for a folder, `machine_unreachable`) shows Core's message
and leaves the field open. A state this version does not know, or none, is said as not known, and a
reason it does not know is left out. The module adds no dependency.

Desktop checks local workspace roots on profile creation and join, and local
paths in terminal root and machine settings. It counts UTF-8 bytes after
trimming and reserves one byte of `PATH_MAX` for the terminating NUL. That
leaves 1,023 bytes on macOS and 4,095 on Linux. An overlong path stays editable
with an explanation. Desktop assumes no limit on other operating systems and
leaves remote path checks to the target machine.

### Adding a machine

A served profile's page in Settings › Profiles has a Machines section
(`crates/app/src/desktop/profile_management/machines.rs`). It lists `GET
/api/profile/machines` and shares the profile through the roster crate's
`profiles::sharing` module: `POST /api/profile/join-window` opens the profile
for joining on the local network, and `POST
/api/profile/join-codes` issues a code, usable once, which also opens the
profile for joining; both last 15 minutes,
take an empty body and a request ID, and answer only the operator. A share
whose reply was lost keeps its request ID, recorded before it is sent and
kept while the app runs, so pressing it again, even on a page opened again,
repeats it;
a refusal shows Core's reason, such as a want of Pro. A success reply
that can't be read counts as lost. A code past its deadline is no longer
shown, and the actions stay available when the list can't be read.

### Machine membership, offline mode, replacement and upgrade progress

The roster crate's `profiles::machines` module and
`crates/app/src/desktop/profile_management/machines/{copy,disconnect,home_move,leave,offline,replace,upgrade}.rs`
extend **Machines** and **Saved requests** with strict fail-closed decoding and
generation pinning:

- **Membership metadata**: `Connection::machines_with_membership` decodes
  `GET /api/profile/machines` with the existing `ProfileMachine` decoder and
  joins each machine's optional `membership_generation` and `home_copies` by full
  machine ID from the same response, leaving `ProfileMachine` unchanged. Role gating uses
  explicit `home: Option<bool>` (`None` fails closed and shows neither Leave
  nor Disconnect nor Replace).
- **Disconnect (Home only)**: `POST /api/profile/machines/{id}/remove` on the
  profile socket sends `expected_membership_generation` and a fresh UUIDv7
  request ID, validates returned machine ID and generation, reports
  `remote_stop_confirmed` and `launches_ended` honestly, and never retries
  automatically on unknown results or across generations.
- **Leave and leave history (Member only, `service.sock`)**: `GET` and `POST
  /api/profiles/{id}/leave` and `GET /api/machine/leaves[/{operation_id}]` run
  on the local machine's `service.sock` without a profile header, independent
  of home reachability. Preflight verifies local machine ID and generation and
  counts open panes in bound `Browser` windows and reads the
  count of unsent or unconfirmed drafts from the local draft store (unknown
  when its file is unreadable). Unknown or unrecognized leave outcomes persist in
  app state and poll `GET /api/machine/leaves/{operation_id}` until resolved
  (HTTP 404 reports "no longer known"); `partial_stop` requires a fresh
  preflight and new operation ID. A preflight with `set_aside` names the copy of
  an ended move that leaving deletes; one that can't be read fails the preflight,
  so nothing is deleted unseen. The request sends its `move_id`. After `409
  copy_changed` nothing has begun: the page reads the preflight again and the
  person answers anew, under a new operation ID. **Saved requests** (`Page::History`, and even
  when the local operations journal is unavailable) also lists
  `GET /api/machine/leaves` and merges retained unresolved leaves from
  `UnansweredLeaves` so lost replies stay checkable even after the last profile
  slot is released.
- **Continue offline (Member only, `service.sock`)**: `GET` and `POST
  /api/profiles/{id}/offline` run on `service.sock` without a profile header
  and serialize reads/writes via a monotonic sequence counter. Continue offline
  is offered only when fresh status reports `state == disconnected && allowed ==
  true` with a verified local machine ID and generation; `superseded == null`
  displays as unknown and agents are never matched by name when
  `registration_id` is null.
- **Replace (`POST /api/agents/{name}/replace`, profile socket)**: available on
  home or a connected member (failing closed when offline status is unavailable
  or disconnected); profile agents load lazily when Replace opens. Check runs
  first under its own UUIDv7 request ID, omits `dir` initially (showing an
  uncapped folder field only after `409 destination_dir_required`), validates
  that only the main agent has `will_start`, and validates
  `destination_membership_generation` against the chosen machine. Execute sends
  a distinct UUIDv7 request ID, echoes all pins plus the exact checked `to.dir`
  (including explicit `null` generation for home), validates completed
  `affected_revision` and `will_start`, requires explicit overlap consent when
  `possible_overlap.may_overlap` is true, rechecks automatically on `409
  affected_agents_changed` or `409 overlap_acknowledgement_required` while its
  page is open (an answer that comes after the page closed waits until a page
  can show it, which restores the selections and asks for a new Check), and
  keeps the exact
  request ID and body across page close on `504 outcome_unknown` or lost
  replies (later `503 home_unreachable`, binding, or `403` retries never clear
  an earlier unknown outcome).
- **Upgrade guide and read-only progress**: single-member upgrades show
  copy-only CLI instructions (`agent-interface upgrade --machine` and
  `--status`) with no trigger button. `GET /api/profile/upgrade` reads the
  latest whole-profile plan read-only, matching by full machine ID and tracking
  `state.id` attempts separately from last reported `version`; lost contact
  during home restarts re-verifies with `Connection::verify()` and keeps the
  last reported plan without marking machines failed.
- **A home that moves or has moved**: any route can answer `503 home_moving`
  (with `retry_after`) or `409 home_moved`, and `binding_refusal_for` alone
  decodes both, as `Error::HomeMoving` and `Error::HomeMoved`, for every
  request on a profile connection and for Leave and Continue offline on
  `service.sock`. Both say that nothing was taken, as a refused binding does
  (`Error::nothing_was_taken`), so a write that meets one is refused and never
  unknown, and `Error::home_refusal` is the sentence for it. It says nothing of
  an earlier try of the same request: where a lost reply keeps a request ID,
  such a refusal keeps it too. Shares, chat messages and their redelivery, Sheet
  feedback and agent replacement use `Error::home_repeated` on that retry so the earlier
  outcome remains explicitly unknown. A terminal asks again while the home moves and
  stops once the home has moved without its machine.
- **What a window says of it** (`desktop/home_away.rs`): `Error` keeps neither
  Core's sentence nor a name, so `HomeAway` holds those, with the move when Core
  gives one. `Connection::home_away` and `Profile::home_away` ask
  `GET /api/profile` for them after a refusal. `Profile::paused` gives, after
  `home_moving` alone, what still answers without that check of who it is: how
  the move stands, and its cancellation. It is no `Connection` and never becomes
  one. The roster poll does so for a
  workspace that is open: `LiveAgents::away` is the one state for a connection,
  the roster stays as last read however long it takes, and one line stands above
  the panes. The poll waits for Core's `retry_after`, at most an hour. A profile
  that can't be opened because its home moves keeps `HomeAway` in the workspace's
  `Registry` entry; its page says how far the move is, and a timer for each
  profile looks it up again after the same wait. No other failure is looked up again without the
  person, `home_moved` included. Core's service restarts at the end of a move, so
  no answer within 30 seconds of the first one missed counts as part of it, for
  both; after that it is an outage as any other. Core can also list the profile as
  failed meanwhile, until its start has settled the move, which counts the same. One
  locked for want of Pro is said at once, and the profile's page asks for it no more.
- **What the views do meanwhile**: a read refused with either code changes
  nothing. A view asks `Error::home_is_away` where its read failed, keeps what it
  last read and shows no error, as the line says it; its next read is made as
  always. A read made of several fails whole with either, as with a refused
  binding (`Error::refuses_any_request`), so no part is taken for missing: the
  roster, the policies with their amendments, the history of states.
  `views::source::Source` keeps every feed so, and a Document, which is asked for
  once, is asked for again until the home is back, and while Core restarts right
  after that. A decision's picture is read again with the next answer that brings
  the decisions, a workbook a link chose opens with the shelf's next good read
  (over Core's restart too), and so does a plan a link chose. The images of a chat
  wait for its next messages, the still of a video's card for its list, and why an
  agent asks for a browser for the next list of those held: one refusal stops them
  all, so none is asked for at each draw. The lists of Waiting on You say nothing
  of their own, and Connections says when it was last read (`Inbox::is_current`)
  and sends nothing. A refused write always says so where it was made
  (`Error::home_refusal`), and so does what a person asks to see and nothing reads
  again (`Error::home_unread`). A repeat after a lost reply says that the earlier
  try isn't known (`Error::home_repeated`). A stream's refusal holds its status
  alone, so the Connections inbox asks `GET /api/profile` whether the home is
  away. What a view failed to read just before is hidden where it is drawn while
  `LiveAgents::away` holds, and stays unread, never shown as empty.
- **Moving the home** (`profiles::home_move`):
  `GET /api/profile/home/move` keeps three answers
  apart: a home that knows no moves (`404` with code `not_found`, as an older
  home answers through a joined machine), none begun (`{"move":null}`), and the
  latest move; anything else is a failure. `POST /api/profile/home/check`
  changes nothing and takes no request ID. Start (`home/move`, `202`), cancel
  (`home/move/cancel`) and the deletion of a copy (`home/copies/delete`) each go
  out once under the caller's request ID, which the caller sends again unchanged
  after an unknown outcome. Only a deletion is not repeated so, as it names one
  very copy: `Undeleted::Unknown` has Core's sentence, the machines are read
  again, and another try has a new ID. A lost reply, one that can't be read or
  is about another move, machine or kind, and any `5xx` but `home_unreachable`
  are such outcomes. `ActionError::home_move_conflict` tells refusals apart by
  `detail.reason`; a reason, finding, failure or copy kind this version does not
  know keeps Core's text, and an unknown phase counts as moving. Only a
  finding's `blocking` rules a move out, and an estimate or total that Core
  gives as `null` stays absent. `HomeCopy::deletion` alone makes what the delete
  call takes, and makes none for an unknown kind; a copy in `home_copies` that
  can't be read is left out without losing its machine, and a machine without
  that list is one Core said nothing of, not one without copies.
- **The move on its page** (`machines/home_move.rs`): **Move home here** is on a
  member's row only where this machine is the home, the state of the last move
  was read and none is under way or being started. It runs the check, whose
  findings stay in the page's own state. **Move home** sends the check's ID.
  `UnansweredMoves` keeps the start by profile while the app runs (IDs only, with
  the move known before it), so a page opened again repeats it unchanged. It is
  settled by its answer, by a `409` of its own, or, once its outcome is unknown,
  by a read begun after that which proves that nothing is left to send. Another
  move than the one known before does so while it is under way, wherever it
  goes, as Core has one at a time, and once it took the home to another machine,
  as only the home starts one. One that failed, or came here, may be another
  client's: the start stays unknown, with how that one ended below it, and
  Core's answer to the same request tells. A repeat refused for any other
  reason, a moving home included, says nothing of the first try and settles
  nothing. Only the person's **Dismiss** drops it unsettled,
  which sends nothing and reads the move once more. `stale_check` and
  `check_changed` lead to a new check, never to a new start. An open check, and an
  open question about a copy, is closed once the latest move is another or stands
  otherwise, or Core says that the home moves: it was asked of the profile as it was.
  `machines/home_move/follow.rs` has the rest, on every machine's page. The move
  is read again three seconds after each answer, or when Core says so with
  `home_moving`, while one is under way, a request ID is kept or the page was
  opened in the pause; `home_moved` stops it. A page at rest reads nothing. It learns
  of another client's move from its agents, which `Management` observes: from
  `LiveAgents::away`, or, where no read of them met the pause, from another home in
  their machines than the one named last. A check or a deletion refused for a move
  tells too. It follows the move from there on (`Section::home_moves`). A failed read
  changes nothing
  shown. A read made while no move is known to be under way asks
  `Connection::verify` too, as another client's move can begin and end between two
  reads. An ended move can be read before the service restarts, so a page that saw
  it go on, or first read it as ended, asks until it knows the new home: until
  `Connection::home` is as the move left it and a list of the machines read after
  that names it, which alone tells on a machine that is the home neither before
  nor after. The page then offers again what it does at rest, and asks on while that
  list has no `home_copies` of the move's other machine: Core has no report of it yet,
  so its copies are missing and it can still be listed as offline. After 40 such
  answers in a row, both together, it stops, as the home can change without a move and
  that machine can be off; Refresh reads once more. A page that opens beside a move
  which ended within ten minutes of now, by whichever machine's clock, catches up in the
  same way where its first list is behind; later it reads once, and Refresh reads again.
  Once their list shows another home than before, this machine's offline status is read
  again too: the one known names the old home, or was held against the old list. With no list before, as when it couldn't be read in
  the pause, that status is read again only if it disagrees with the new list.
  **Cancel the move** needs `can_cancel` and a move that began on this machine, and
  cancels only the very move that was shown. Its
  ID is kept as the start's is, and is settled by its answer or by a read in which
  that move ended or another is the latest; Core can take minutes to answer, so the
  reads go on meanwhile. A page opened in the pause has no connection: it reads and
  cancels through `Paused`, and connects anew once the move has left the pause. It
  follows the move from the refusal on, also one that it first reads as ended. Where
  nothing answers any more, the profile's entry says whether to go on waiting. If
  Core restarts between the read of the profile's entry and the handshake, that is
  tried again up to three times; an entry of another profile or machine never is. That
  connection then also starts what the page could not: its connections ID, its agents
  and Secrets (`Management::connected`); what is connected already is left alone. How a
  move ended is shown for seven days, or until it is dismissed in this run of the app.
  `machines/home_move/copies.rs` lists what moves left on each machine. Where
  one holds two of a kind, as after home and back, each is named with the end of its
  move's ID, before a disconnect and leaving too (`copy::told_apart`). After a
  deletion that isn't known the note names it so too, and says by the present list
  whether that very copy is still listed, as the other may be alone by then. That is
  all it says: a copy that can't be read isn't listed either.
  **Delete** is there under the same condition as a new move (`home_at_rest`),
  for one copy at a time, and only for the very copy still listed when it is
  confirmed. Each press has a new request ID. `UnansweredMoves` keeps by profile the
  machine whose copy is being deleted, and counts the answers, also when the page that
  sent the deletion is closed. So every page of the profile holds back **Delete**
  meanwhile. Whatever the answer, each reads the machines again, and nothing more is
  deleted before that list is there. What is said of the deletion stays, on the page
  that sent it, until the next press or Refresh.

### Approving join requests

Every machine of a profile hears the machines asking to join it. The roster
crate's `profiles::join_requests` module reads them on the profile socket
(`GET /api/profile/join-requests`), answers one with `POST
/api/profile/join-requests/{id}/approve` or `/deny`, an empty body and a
request ID, and follows the push stream's `join.request`,
`join.request.closed` and `resync` frames, each a moment to read the list
again; a closure frame also says how the request closed. Agent Interface Core lists
the requests to any authenticated caller and marks each with `can_approve`,
true for the owner and for an agent with the Machines capability; the app
says so when the list is refused. `crates/app/src/desktop/join_requests.rs` keeps one list per
verified profile connection, shared by every window, on a stream thread that
reconnects after a growing wait while the service refuses it and stops for a
service without the route. A failed read keeps the list shown and is tried
again five seconds later; a read started before a closure is discarded and
read again, so an answered request does not come back. An answer whose reply
was lost keeps its request ID: pressing it again repeats the same request,
and once its request is no longer listed it is sent again by itself, up to
five times, to try to recover the first answer and its outcome (showing it as
unknown if all five attempts fail). A success reply
that can't be read counts as lost. The other answer takes a new ID. A
refusal shows Core's reason under the request. Each request carries the
asking machine's fingerprint, the agent that started the join, if one did,
and `can_approve`: the app offers Approve and Deny only where Agent Interface Core says
this caller may answer. Waiting on You draws the requests of its pane's
profile above the decisions, from the same shared list, so an answer given
in one window shows in all. The sidebar only marks a workspace's slot while
a request for its profile waits.

### Verified profile selection

Profile selection uses an explicit cancellable handoff in the app crate. Each attempt retains its discovery client and requested profile ID, reads one profile entry and authenticates its connection before exposing a selected result. Per-owner tickets reject superseded or cancelled completions, including repeated choices of the same ID. Entry labels and readiness confer no connection authority, and a failed choice supplies no replacement for existing workspace connections. This handoff performs no service or account changes; workspace activation consumes only that authenticated result.

The native `ProfilePicker` component consumes an explicit discovery client and the selection handoff. Catalog tickets invalidate stale refreshes and rows; only currently ready IDs can start verification. Selection emits an authenticated connection or a fixed error, never a binding from discovery alone. Closing cancels pending work, and committed/closed pickers reject further interaction. The workspace menu opens this picker to create a workspace bound to an existing ready profile. Without its name field and New profile row, the picker also chooses the profile of a workspace that has none or cannot reach its own. That change keeps the workspace's tabs and panes and saves through the store's usual rules, once the workspace still has the profile it had when the picker opened. A missing profile's panes are left as they are, so an attachment without a server follows the new profile. A workspace without a profile is bound by `adoption::Binding`, read on a worker, with the window's tmux server as the one its other sessions keep. The status row's notice that its panes were closed adds how many shells it left running and the `tmux -S SERVER ls` command that lists them.

Profile-bound session discovery retains a verified connection and queries only the tmux socket its entry names. It verifies the original provider binding before and after each read-only session listing. A failed check clears session names and returns the full origin, the typed profile error and a message for both choosers. Only a binding mismatch reports a change of profile or machine. Visibility generations and cancellation discard obsolete reads. This path neither starts servers nor attaches clients. Workspace choosers supply their own verified connection.

Verified connections also carry an opaque, process-local cache key. Clones share
that key; each fresh authenticated handshake gets a new one even if its full
provider identity is unchanged. The desktop roster registry deduplicates by both
origin and this key, so retained panes keep their old worker while a fresh
connection gets its own. The key is neither serialized nor used as request
authority; validation still uses the full profile identity.

`roster::profiles::runtime_context` acquires an agent registration from a bound
inspection and retains that registration, runtime and verified connection for
refreshes. List-derived navigation supplies its observed registration
immediately. Retained requests always include `expected_registration_id`;
replacement or removal invalidates the target. Native Agent cards consume this
retained context. The service reports no permissions of an agent's runtime,
and the card reads no local runtime files or home directories.

Native pane and attachment choosers retain an explicit discovery origin. Bound
constructors use the verified connection for both session and team observations;
a workspace without a profile keeps the window's own tmux server. Session replies
must match the retained full identity, and worker visibility generations discard
hidden reads. Event owners can retrieve the retained connection and must validate
it against their workspace before accepting a choice. Bound new-pane choosers
retain registrations for Agent cards. Desktop routing constructs them from the owning workspace connection.

Workspace records may carry an optional stable `profile_id`. Schema-v2 projection
and ordinary three-way conflict handling preserve it; endpoints, lifecycles and
credentials are never persisted in the layout. A missing or null ID means a
workspace without a profile. A native picker can create a workspace for an
existing ready profile. Restored bindings resolve through read-only discovery and
an authenticated handshake, with bounded concurrent attempts and explicit retry.
Unavailable bindings display a connection state and the reason; for a profile the
service lists as failed, that is the service's own `reason`, wrapped and shown as
given, with no button to start the service and no command of the app's own.

Each workspace retains its verified connection and status source. Workspaces on
one profile share one attempt and one connection while its identity and
endpoints are unchanged, so they share a status poller. Pane entities,
attachment choosers, attention markers and new native windows inherit that authority.
Changing a saved binding or explicitly reconnecting invalidates old pane owners;
delayed callbacks cannot apply to their replacements. Cross-workspace tab transfers
require the same connection instance. Bound
terminal attachments use only the verified tmux socket, recheck the provider before
and after attachment, and release the owned client if that final check fails.
Bound panes never create ordinary shells on the window's own server.
A bound shell comes from the provider: when a pane with no attachment connects,
`POST /api/profile/shells` ensures a session for the pane on the verified tmux socket,
and the app then attaches to it. A new pane sends no folder, so the shell starts in the
profile's home. When a saved Close Pane or Close Tab leaves no pane holding the shell,
`DELETE /api/profile/shells/{shell_id}` ends it; the app never kills the session
itself. Before closing, it reads each shell's panes (`list-panes`, then the terminal's
foreground process group with `ps`) and asks the person first when a command other
than the shell is in the foreground; a shell it cannot read counts as busy. A shell the
service did not end is reported in the status bar. These shells are left out of
session choosers. The app
sends no environment and never starts a bound tmux server, so the app's launch
context cannot reach the shell. A profile itself
is selected by its workspace. The CLI accounts section routes to Usage
over that profile’s workspace. It does not read, replace or delete the
separate sandbox login store. Open shell remains a separate command.
Access's GitHub tab
(`views/access/github.rs`, on `roster::profiles::github_identity`) reads who
agents act as through Agent Interface Core's credential gate (`GET /api/github/identity`): the
owner's choice (automatic, bot or personal), the mode it comes to, whether
`GITHUB_TOKEN` is stored (never its value), whether the GitHub App is ready, and,
from services that report them, the App-wide `app_state` (`none`, `connected`,
`refused`, `uninstalled`, `suspended`, `unknown`), its verified `bot_login` and a
`problem` `{code, message}` shown in the app's words for known codes, else Core's. The
owner changes it with `PUT /api/github/identity` `{"default": ...}`, whose reply is the
whole read; anyone else sees the tab without the choice. Settings has no GitHub row and
its Secrets list pins none for `GITHUB_TOKEN`: a secret the gate reports a `problem`
on still shows it in Agent Interface Core's words under its row. The list follows
`github.identity.changed` on the push stream while Settings is open and reads the
secrets again on each, so a change made in Access is not left stale there. One agent is set apart in Access:
the agents list carries `github` `{mode, source}` while the profile has a GitHub
credential (a present malformed field fails closed to `Unknown` and renders
read-only), and `PUT` / `DELETE /api/agents/{name}/github-identity` set or clear it,
answering with the new `github`; the Access pane's three-second read shows changes made
elsewhere. Agent Interface Core's GitHub identity fixtures were vendored
into `crates/roster/src/profiles/github_identity/fixtures/`; a test reads the
profile default (`GET /api/github/identity`) from them. `roster::profiles::github_setup`
holds the client for setting up the profile's GitHub App and the owner's device-flow
sign-in, on the home's own service and the owner's `secret.manage` alone: read, start
and cancel the one setup attempt (`GET`, `POST /api/github/bot-setup`, `DELETE
/api/github/bot-setup/{id}`), confirm its installation under the preview revision shown
(`PUT /api/github/bot-setup/{id}/installation`, refused 409 `preview_changed` with the
fresh attempt), and start and read a sign-in (`POST /api/github/sign-in`, `GET
/api/github/sign-in/{id}`).
Refusals keep Core's `reason` and what to do next (`home_machine`, `current`,
`existing`, `field`, `setting`, `sign_in_id`). A start leaves out the options its source
doesn't take. Pages it may open are offered only as Core's own on loopback with a port
or HTTPS on `github.com`; key material, paths and callbacks never pass through the app.
Its fixtures are vendored byte for byte into `github_setup/fixtures/`. Its screens are
Access's GitHub tab (`views/access/github.rs`, one home for setting the App up and
signing in): while the tab is shown the pane's three-second poll
reads the identity, the setup attempt and a pending sign-in, so a device-code sign-in
is followed without a stream. Changes go one at a time, and a read that started before
a change's reply is dropped rather than shown over it. A start opens Core's page
itself; `credential_exists` turns into a replace confirmation naming the existing App
or token, `attempt_conflict` and `preview_changed` adopt the attempt Agent Interface Core sent back,
and `home_only` hides every action and names the home machine.
The tools that agents here can't use for GitHub yet are not GitHub's to say but the
service's on this computer: the tab shows every entry of `tools_missing`, the list
that a refused first agent brings up too (`Connection::health`). Core looks at the
tools to answer, which may take seconds, so
`views/access/github/tools.rs` reads it apart from the rest of the tab, begun with
each of the tab's reads, one at a time and for 15 seconds at most; the roster's own
pass gives up after two and doesn't carry it. A read that fails keeps the lines. A
restart (`Client::restart_service`, after `Client::agents_running`) is one of the
tab's changes, so nothing else is sent meanwhile. The tab pauses its reads.
While the tab is shown, Access also pauses browser reads and stops applying
roster replies. The shared roster worker keeps running. On a successful
restart, the tab advances the shared listing cutoff and requests a fresh
read. A failure from a request started before the restart finished can then
arrive late without showing an outage in Access. The identity's read carries
`git_author` `{name, email}` (the Git author agents' commits carry), `pat` `{present,
set_at}`, `editable_here`, `home` `{name}`, and (when reported by Core)
`sign_in_available` (nullable, where missing means unknown rather than false),
`supported_token_kinds` (`classic`, `fine_grained`, or unknown kind names kept
verbatim), `required_scopes`, and `fine_grained_permissions` (`repository` and
`account` maps). Device-flow sign-in is offered only when `sign_in_available` is
`Some(true)` (missing or `false` hides and guards it). A runtime refusal naming
`github.oauth_client_id` disables it for the visit, and an explicit `true`
clears that refusal. Token permission guidance is rendered strictly from Core's fields
separated by token kind (never hard-coded or mixed across classic and
fine-grained tokens, showing unknown kinds by name alone, and labelling
fine-grained permissions as guidance for GitHub intake only without implying
verification or write access). `PUT` and `DELETE
/api/github/identity/author` `{name, email}` and `/api/github/identity/pat` `{value}`
change the author and the owner's token on the home alone, and the tab reads the
identity again rather than trusting a reply. A pasted token is typed into the masked
secret field and overwritten once sent. When the token form opens or you return to the
active window while the tab is visible and the field is empty and focused, it checks the
clipboard once for a single `ghp_` or `github_pat_` token and fills the masked field.
There is no polling, storage or logging. Manual paste replaces an auto-filled token, and
nothing is sent until **Save**. With `editable_here` false the tab draws the
App, token and author as status rows without actions and names the home machine.
Below the rows, Open shell opens a profile shell
(`POST /api/profile/shells`) for anything else, and shows the commands that set Git's
name and email only when the shell's launch settings put `CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
`GH_CONFIG_DIR` and `GIT_CONFIG_GLOBAL` inside the profile's folder (the tmux socket's
parent); otherwise it says the profile shares this computer's logins. Each command sets
its folder itself with `env`, spelled exactly as the launch setting gives it, because
the shell's startup files can change its own variables; a folder that can't be quoted
alike in every common shell shows no commands. An Agent card removes its agent
after a confirmation: the app stops the session, then deletes the registration, because the
provider refuses to remove a running agent. Both requests carry the registration the
card shows as `expected_registration_id`, so the service refuses to stop or remove a
replacement made under the same name. The Skills view and the Documents section
add a person's own folder or HTML file to the profile through the provider: a skill is
copied for every agent in the profile and the folder stays in place, and a document is
published under the reserved `operator` author. On the Rust service, a profile's
management screen lists its secrets by name (`GET /api/secrets`) and sets, replaces or
removes a listed one (`PUT` and `DELETE /api/secrets/{name}`, each with a new
`x-agent-interface-request-id`). A value is typed into a field that shows only dots and has no
copy, selection or accessible text, and it is never shown, logged or saved. What was
typed is overwritten when the field closes, backspace overwrites what it removes, and
the worker's copy is overwritten after its request; the request body that carries the
value to the service is freed, not overwritten. A refusal shows the service's own
message, which never quotes a value, except a refusal because the profile's service
changed, which shows the app's own sentence for that. A change takes
effect when the service next starts, so after one the section shows a paragraph for the
system the app was built for, with each command it names and Copy. On macOS it covers an
installed login service (`agent-interface service restart`) and a service started with
`agent-interface up --detach` (`agent-interface down`, then `agent-interface up --detach`); elsewhere it gives
only the second pair and says those commands don't apply to an installed login service.
The app runs none of them. Native create and setup controls use the captured
operator client and durable recovery controllers; unavailable provider
operations are shown explicitly. Existing standalone
workspaces retain their ordinary shell behavior.

Sidebar attention actions, retained view events and Jump results capture their
workspace, connection epoch and library origin before dispatch. Navigation validates
that origin and selects the original workspace; a removed, rebound or reconnected
workspace rejects the old callback. Jump activates the displayed target rather than
looking up its old list index again. Closed view entities and replaced popovers
cannot dispatch into their successors. Moving a retained view renews its event
subscription for the destination workspace; events from the previous subscription
generation expire while the view and its conversation state remain intact.

New Tab and Split controls capture the displayed workspace, selection and connection
epoch. They open a draft (`desktop/draft.rs`) that nothing saves: an empty leaf
with its own ID, drawn as a tab of its own or split beside the focused pane, whose
finder takes the keys. The draft keeps its captured target and is dropped when that
target is no longer current, on Escape with nothing typed, by Close pane or Close
tab, or by keyboard navigation, a click on another pane (which takes the keys from
its finder), or going to an agent, a swarm tab, a profile view or a browser, even
when the selection does not move. The draft is what is selected: Attach, Detach
and a new tab's Rename do nothing while it shows, from keys or menus, divider and
pane-header gestures do not start, and focus mode does not hide it or its
neighbours. Its finder is exempt
from pane retirement, which only knows saved leaves. A choice waits while another
save runs or a failed one awaits retry, and a draft takes one choice only; otherwise it turns the captured target into
the save intent, the new leaf taking the draft's ID. The draft stays drawn until
that save lands and moves the selection; then, while the leaf is still the
selected, empty pane of the same owner, the choice is replayed into it. Connections
chosen where the workspace already has its pane goes there without a save. A
workspace without tabs shows its first tab's draft, except under the covering first
run or the profile flow. Creation refuses stale callbacks and rechecks after
consuming a pending library update, before creating a save intent. Keyboard commands capture at dispatch;
rendered buttons, Jump commands and tab options retain their displayed destination.
Tab-menu listeners also retain the menu generation, so a retired listener cannot
consume a replacement menu or its creation target. Name editors and inline pane
choosers accept events only from their active entity. Tab operations, name commits
and icon changes recheck the selected workspace origin after pending library
updates, while focus changes within the same workspace remain valid. Attachment
and terminal openers also capture the pane origin before their own refresh; a
nested refresh cannot turn an earlier bound action into a lookup on another source.
Sidebar workspace/tab choices, menu openers, pane focus and tmux window controls
retain their rendered origin. Tab reorder and resize gestures reject binding or
connection changes even when saved IDs and tree contents remain unchanged; a
workspace move checks only that both workspaces still exist;
retired terminal entities cannot receive window-selection callbacks. Workspace
menus also retain an opening generation, so an old action cannot consume or
replace a newer menu. The unavailable-profile retry button retains its displayed
origin and rechecks pending library updates before resetting connection state;
delayed retries cannot discard a different or already recovered connection.
Close Pane and Close Tab capture the selected origin before consuming library
updates and reject changed bindings or connection epochs even when tab and pane
IDs are unchanged. Fresh local closes still work for unavailable profiles.
**New Profile…** in the application menu shows New profile's screens in the
active workspace window. Settings › Profiles offers Add agent for each profile
the service serves.

Save reconciliation treats a workspace's profile binding and its tab contents as
an ownership boundary: a concurrent binding change cannot merge with a pane edit,
tab addition or transfer in that workspace. The transaction rechecks this against
the latest stored layout, so a pre-save UI check alone cannot authorize a stale
edit. Connection-unavailable content also hides retained native web surfaces, and
background focus resets preserve an open profile picker's keyboard ownership.

Profile-bound Team cards retain a listed agent registration on Alt-click and save
it as `view_registration_id` in the schema-v2 pane. Bound agent overview reads
require this registration and the owning workspace connection;
restoring a saved card cannot reacquire a same-name replacement. A separate native
card reads the agent's inspection and makes no launch-policy claims. Refusals
clear the card. Name-only
saved cards require reopening from Team, and removing a workspace binding does
not turn a registration-pinned card into a name-only read. The card's other
sections (Connections, Skills, Policies and Usage) read on the same connection
after that registration check; choosing a skill or policy row emits
`bound_agent::Opened` to open it in the reader (matching store skills against
the skill catalog for provider snapshots). Name-only terminal navigation is unavailable.

The new-pane chooser opens no Agent card, and no view the status row alone
opens: its rows are the terminal, agents and their runs, browsers and swarms,
connections, sessions, and the Documents and Sheets shelves. Its prompt
searches in the app, over what the
chooser already holds: the Documents and Sheets rows, the Team read, the session
list, the connections the sidebar reads, and the documents and sheets lists.
Typing sends no request. A bound chooser reads the documents list through a
view `Source` of its own (the Documents view's read, up to five pages) and
the sheets shelf with `sheets::Client::list_all` on a profile reader,
each when shown and every 15 seconds after, both paused with the chooser;
a failed read keeps the last list. A search of everything chooses its first
row only once both have landed, as it waits for sessions, Team and roster,
unless that row is the terminal or a view answering at its label's start:
nothing a read brings can rank above it. Inside a group nothing is chosen
until the group's read lands, since what it reads comes above the group's
fixed rows. The first screen waits for no read but keeps a chosen agent or
session while those reads are out, so a reveal keeps it. Keys pressed before
the next frame act on the selection that frame would draw, and number keys
reach only rows numbered on a first screen already drawn.
Choosing a document or sheet emits a `Link` to it; the window stores it as
the pane's `views::Opening`, as it stores a chosen section, with the pane's
workspace and owner (its profile connection, or none). It opens only in that
pane of that workspace and owner once the workspace pane exists, through
`decisions::open_link`, the path a link in Waiting on You takes. Openings
are dropped when another library opens, and once a layout or profile change
leaves the pane gone, showing something else, moved or rebound, unless its
save is still out.

Profile first-agent setup uses setup schema 4's request model. Preparation
captures a served profile's ID and immutable agent choices, each checked as the
setup contract words it: a UUIDv7 request ID, the name, folder, runtime, model
and brief, and at most 32,768 bytes, or 32,775 for the cancellation, whose body
changes only the action and keeps the original request ID. Events carry no
identity: bounded JSON-lines decoding checks each event's schema version and
request ID, the result's action, rising sequence numbers and one final result,
and keeps a status, code or retry it doesn't know as it came. Only `agent_ready`
naming this agent with its CLI running is readiness, and only
`request_cancelled` naming this request allows new choices; unsafe cancellation
preserves the original operation. The service's setup fixtures are copied byte
for byte into `crates/roster/src/profiles/setup/fixtures/`. These models invoke
no process.

Profile runtime catalogs come from `agent-interface runtimes --json` (schema 1), run
with the captured discovery executable and caller context. It names no profile:
what it lists is this machine's. For another machine in a multi-machine
profile, Add agent reads `GET /api/profile/machines/{machine}/runtimes`,
falling back to the profile's default tool when an older service does not serve
that route or the remote machine runs an older Agent Interface Core. For both catalog
sources, Add agent offers installed runtimes with `launch_supported` and excludes
`shell`. When older catalogs omit that flag, only `claude`, `codex`, `opencode`,
`antigravity` and `shell` default to true. An explicit false always wins.
Add agent submits `POST /api/agents/start` (`roster::profiles::setup::start`).
First-agent setup separately offers Claude Code, Codex and Antigravity.
Catalogs keep authentication, executable availability, ordinary launch and
first-agent setup support separate.
Provider paths and unattended argument examples are discarded; these reads cannot
launch runtimes or authorize an account operation. Discovery remains bounded and
cancellable, and retained catalogs carry their full origin for deferred consumers.

Local lifecycle `Operation` owns a prepared create request together with the
discovery client's captured executable and caller environment. It runs
`profiles create --starter core-v1 --request-id ID --json -- NAME`, with
`--root DIR` before `--json` when the request names the new profile's workspace
root (saved in the request, so a restored one sends it again). A refusal over
a root is kept as the receipt's category: `dedicated_root_required` when the
new profile needs one, `profile_root_required` (the app's own word) when a
profile already on the machine lacks one, and Core's `workspace_root_invalid`
or `core_internal_path` for a folder it can't take. Asking again
resends that request under the same ID, which the service answers with its first
result and never a second profile. Exit 0 with the new profile's entry is
success. On a first send, exit 1 is a refusal and 3 a service it could not
reach, so nothing was made; 2 is a request it could not read, then and on any
repeat. A refused repeat settles only when no listed profile has the name, since
the first send may have made it. Any other result leaves the outcome unknown.
Cleanup terminates only the direct command and never the service's process
group. Callers must persist original request state before exposing lifecycle
actions in the UI. No lifecycle control is automatically invoked by discovery or
selection. The output sink is an anonymous regular file, so inherited service
writers do not receive SIGPIPE when the consumer finishes or exits; output above
the limit is refused during invocation.

Profile setup execution owns immutable schema-4 requests and the captured provider
client. It emits only validated progress steps before exit; terminal readiness or
cancellation is returned only when the result matches the process exit contract;
a status the app doesn't know has no exit code to match. Timeouts and loss of observation terminate and reap only the direct
command, leaving the same request with an unknown outcome for explicit recovery.
Neither cleanup nor closing confirms provider cancellation or rollback. The
consumer does not detach a setup command and allow a concurrent retry.
Private request files and anonymous regular output files preserve inherited service
writers, while observed output bytes and stream events remain bounded. The provider
owns long-lived service logging. No setup executor is invoked by discovery or
selection; native recovery controls persist the exact request before execution.

Create request checkpoints use a private consumer format, version 2, separate
from the provider protocol. They keep the exact generated request bytes and the
first result: the new profile's identity, or a refusal code. Restoring validates
the original request and saved result without discovery, new IDs or command
execution. A record of any other version reads as invalid and can be
forgotten. Checkpoints are written in insertion order and compared byte for
byte, so the roster turns on `serde_json`'s `preserve_order` itself rather
than relying on another crate to. Provider diagnostic prose is discarded. A
restored record supplies expectations only; durable storage and verification
of the original operator context are required before a restored request may
execute.

Setup request checkpoints retain both generated schema-4 bodies byte for byte,
including cancellation's original ID, profile ID, project and brief. Earlier-schema
records are skipped by setup scans (and stay unreadable and unreplayable until
forgotten), while a damaged or newer-schema record blocks new first-agent
requests until it is forgotten.
Restoration validates all choices and rejects changed or noncanonical bodies
without discovery or allocation. The private format records request intent only:
interrupted output streams and successful readiness/cancellation are not inferred
from it. Durable storage remains required before recovery can submit either body. No setup UI is activated by restoration.

Profile control-plane clients capture the working directory with their executable
and environment; all discovery, lifecycle and setup commands use that snapshot.
Private executor recovery records wrap model checkpoints with an operation kind.
Environment values are not persisted. A record reopens however the app was launched,
because launching from another terminal or after a reboot changes the environment
without changing the operation: its request ID, and for setup its profile, pin
it. This is not authentication of an
executable or protection against malicious same-user record replacement. The durable
controllers and native recovery panes described below build on these records.

Private operation journals use an owned 0700 directory and 0600 records. Directory
components and record opens reject symbolic links; file descriptors pin the root
for subsequent access. A stable advisory lock serializes independent windows and
processes. The lock guard explicitly unlocks before closing its descriptor, so a
concurrently spawned child cannot prolong a completed operation's lock before exec.
Compare-and-swap revisions prevent stale observations from replacing
newer ones. Writes use exclusive temporary files, file sync, atomic rename and
directory sync; a write error may follow replacement, so callers reread before
retrying. Bounded binary records retain exact opaque capsules with identity,
revision and checksum validation. The existing `rustix` and `sha2` dependencies
provide descriptor-relative filesystem operations/locking and corruption checks.
The journal grants no operation authority and invokes no provider; controllers
must validate capsule context and state, persist before submission and reconcile
uncertain writes before native recovery actions can be enabled.
On macOS, the journal also refuses extended ACLs through the open descriptors:
mode bits alone cannot establish privacy there. This deliberately includes
otherwise restrictive ACLs. Opening an existing journal syncs its parent too,
so an interrupted directory initialization cannot bypass that durability step.

The MIT `native-fs` workspace crate keeps Darwin ACL and FSEvents FFI, and the
signal-mask reset for processes the app starts, outside the safe app, `code` and
`code-text` crates. On macOS `code` hears through it of changed files, and
`code-text` uses it to keep the access list of a file it writes: it reads, sets
and clears a list and refuses nothing itself.
The lists and the reset use the existing MIT/Apache-2.0 `libc` dependency for
system types; FSEvents adds the one crate `objc2-core-services`. No additional
service is introduced.

The app's lifecycle controller stores exact request intent before submission and
syncs a `Submitted` phase before invoking the provider. Recovery asks again
under the original request ID, which the service answers with its first result.
Journal keys derive from the original request ID, so duplicate enqueue
attempts cannot silently replace intent. Each invocation claims a revision and
may publish its validated result only after the updated capsule is durably
stored at that revision. Competing observations fail closed; the caller rereads
the same key after errors. A terminal result disables further controller
commands and remains lifecycle progress, never authenticated content access.
Native action controls invoke the controller off the UI thread. First-agent setup
uses its own controller and journal with the same durable recovery boundary.

Recovered controller state crosses a fresh directory-sync barrier before it is
returned or treated as terminal. A visible record alone cannot establish durable
completion after an earlier post-rename sync failure. The journal's plain read,
which only tests use, inspects storage without that barrier; `read_durable`
provides it.

Setup terminal observations have a separate private checkpoint from request
intent. They retain the request, action, sequence and bounded outcome/retry
fields, including the launch ID, when one was named, for confirmed readiness.
Normalization keeps setup's message as one line of plain text, at most 600
characters, with control and direction-changing characters removed, and drops
other provider prose and unneeded result details; restoration
revalidates the result through the schema-4 stream rules and requires
canonical encoding for the original prepared request and explicit action.
Progress is never reconstructed as terminal authority. The executor must still
verify the matching process exit before a controller durably saves an outcome;
these model checkpoints neither prove that exit nor grant content/account access.

The setup controller persists both exact request bodies before execution and
records cancellation intent before invoking it. An unknown cancellation outcome
permits only an explicit retry of that same cancellation; it never resumes
first-agent work. Confirmed unsafe cancellation preserves the original setup
request, while validated retry policies govern subsequent explicit attempts.
Readiness and successful cancellation close the request. Every claim and result
uses journal revision checks, and recovered state crosses the durability barrier.
Progress carries the record key and revision for deferred UI checks; terminal
results are returned only after matching process exit and durable storage.
Native recovery controls retain the original record key and revision while invoking
this controller off the UI thread.

New workspace is one popover: a name, the profiles to bind it to, and New
profile. Without Agent Interface Core the name is typed in place. Where Core is
installed but its service can't be reached (`Error::NotRunning`, exit code 3 of its
command), the popover says so and leads to Core's setup, as Settings › Profiles
does; Core answers the same whether it was never set up or is stopped. That click
starts the service before anything is asked (`onboarding::SetUpFrom`,
`Clicked::SetUp`), once tmux and Git are there. If Core then lists a profile, served
yet or not, setup closes and what was clicked in is there again: New workspace with
the name typed, the popover for a workspace's profile, or Settings › Profiles; no
workspace is made. An empty list asks for a new profile or one to join, and a service
that doesn't start, or whose list still can't be read, is "Agents can't start yet",
whose Try again starts it again. The app never starts it without such a click, but
for a saved profile that first run carries on with. Choosing a
profile runs the authenticated selection before the workspace is saved; the
workspace takes the typed name, or the profile's when none was typed.

Settings › Profiles opens one profile at a time. Opening it captures the
selected library location once and opens a private lifecycle journal; it runs
no lifecycle action, and the app has no start or stop of a profile's service.
Saved requests enumerates bounded record IDs. The full history validates one
page of durable snapshots at a time. A profile’s list includes its own records
and unfinished creates that have no confirmed profile ID. Settings also offers
the library’s full request history even when the profile list fails to load. Lifecycle
records are kept, and the journal refuses new requests once it holds 4,096.
Try the same request again is the one action on a sent request: it resends the
same request under its original ID. Worker
generations reject stale results and controls. A successful result remains
progress metadata: workspace selection still performs the authenticated
handshake. Fresh first-agent setup choices remain separate from saved-request
recovery.

New profile runs as two screens across its workspace's content area: name, then
its orchestrator. It shows in one workspace only: the one it was opened from,
and once it has connected to its profile the one made for that, which it knows
by its ID from before the save that makes it (`Flow::workspace_proposed`), for
as long as that is on this profile: Change profile keeps the ID. If that save
is discarded, it goes on where it was opened from. Another
workspace on the same profile shows its own content. If the workspace it was
opened from is deleted before that, in this window or another, it goes on in
the one shown then, with what was typed. Once the profile's own workspace is
gone, it is not shown over another one.
While its workspace is shown, the screen has the keyboard as a pane would:
`Flow::focus_handle` names what takes it, the screen's field or, where a sign-in
or a wait shows none, the screen itself. It is given when the workspace is shown
again, however it was chosen, and never taken from another field of the screen.
The name screen takes an explicit profile name and records one immutable create
request in the same durable lifecycle journal. The service serves a profile from
the moment it makes it, so the screen then runs the authenticated selection;
only that verified selection binds the workspace. An unconfirmed create
is resent under its original request ID, which the service answers with the
profile it made, rather than as a new request. A profile starts clean: when this
computer's own Git name and email are kept, the saved request records
`git_identity: "copy"`, a private mark the service never sees; the service
copies nothing, so once the profile is running the app sets those two in it, as
for a name and email typed there. Otherwise the mark is omitted, keeping the
saved request's bytes unchanged, and recovery restores whichever request was
saved. The orchestrator screen reads the profile's runtime catalog
and, each time it does, this machine's `GET /api/runtime-accounts`, so each
tool card can say whether the account an unpinned launch uses is signed in, and
a tool without one is signed in to first; with no such read, none is said to
be, and Start stays. Its Start saves and sends setup's `first_agent` request; Add
agent uses the service's own start instead. Setup is
complete once setup says the CLI runs (`agent_ready`), whatever its terminal
shows: its pane opens then, so a sign-in happens in its terminal and focus lands
there. It opens in the window setup runs in (for Settings, the one under it),
which does not come to the front for it: the person may be in another window or
program by now. If only another window shows the library that setup belongs to,
it opens there, and that window comes forward while the person is still in
Settings (`show_in_browser`). A CLI that exits right away is a failed setup,
worded by its code under the button; recovery of its saved request stays under
Earlier setups and in the profile's Settings page.

Native profile management exposes saved first-agent setup separately from the
current runtime catalog. It opens a private setup journal from the already
resolved library directory and renders validated records in bounded pages.
Retries and cancellation retain the original profile ID and request bytes. Progress is checked against its journal key, request, profile and
revision; superseded pane tasks cannot publish results. Stopping observation
reloads the same record and never reports safe cancellation. Confirmed setup
readiness does not authorize account access or open an ambient terminal.

Fresh setup admission validates existing durable setup records and inserts the
new intent under one journal lock. An open request blocks every other first-agent
request of the same profile, whatever agent it adds, since it may still make the
profile's first agent; an orchestrator's Start waits while one is open, and the step
says so beside Earlier setups. A request closes
on confirmed readiness, safe cancellation, a cancellation answered
`request_expired` (the request never runs now; what came of it before stays
unknown and listed), or a result whose retry policy says this same request can
go no further (`new_request` or `none`). One setup says can be
sent again (`outcome_unknown` or `setup_failed` with `same_request`), or whose
retry the app doesn't know, stays open. The recovery view shows the result's code
with the app's own words where it can point to a remedy (`cancellation_unsafe`,
`agent_conflict`, `runtime_missing`, `sandbox_unavailable` with setup's reason,
`invalid_request`, `service_unavailable`),
else setup's kept message, then a next step taken from the same retry and open
or closed state that offers its buttons. It never says the agent wasn't added:
the answer to a request sent again may describe only that send. Forgetting a request removes only the app's saved record; it
runs no command and keeps any agent the request created. A record the app
cannot read fails closed: it
holds back every new first-agent request until it is forgotten, and the form
says "A saved setup could not be read. Forget it under Earlier setups to
continue." Unsafe storage always fails closed. A directory durability barrier precedes the
check, and the bounded scan has a read budget. Catalog-facing pending reads are
observations only: actual admission repeats the check atomically. This local
journal rule does not replace the provider's own request serialization.

First run makes the person's first profile with New profile's steps, or joins
one, and binds a
workspace to it through the same handshake as any profile. A first profile
this computer already has is kept rather than made again. tmux-only use, with no Agent Interface Core, stays
unbound.

A profile workspace separates connecting from a failed connection (showing the
reason as noted above). A stopped agent's
pane offers Resume and Start new. Both send `POST /api/agents/{name}/start`
with `wait: true` and `resume: true` for Resume or `resume: false` for Start new.
Every start and restart of an agent that the roster lists, from a pane, the agent
menu, Team, Plans or an agent's card, names the registration shown there
(`expected_registration_id`), if the service listed
`agent_start_restart_registration_v1`, as only a profile's home does. Core then
refuses it for another agent of the name with 409 `registration_changed`, and its
sentence is shown. A pane whose roster already names the other agent says so itself and
lets go of its start. It is the registration as the button was drawn or its menu
opened, whatever the roster says by the press; a button is another element for
another registration, so a press that began on one never ends on the next. An older
service, and a joined machine's own socket, go by the name, and the pane then opens
whomever the roster lists.
Failed roster reads lose status, not access: the last roster stays shown as current until
it is 30 seconds old, then status is unavailable, with a status note. tmux keeps the
sessions and panes stay attached throughout, while the read retries.

Native first-agent setup captures one profile entry and the operator
client before loading choices. First-agent setup reads its private setup
journal, whose open requests hold back a new one, before loading the runtime
catalog; Add agent loads the catalog without opening that journal.
An explicit project folder, name, brief, runtime and optional catalog model are
frozen with the greeting choice into one original request. Antigravity CLI can't
take a brief silently, so Agent Interface Core sends it as its first turn; with the
default brief, which asks the agent to greet, the request asks for no separate
greeting. Confirmation hands the retained controller and prepared
request to recovery with its original key established before admission or I/O.
Admission repeats the pending check atomically. Failed or interrupted submission
keeps recovery on the original key; queued form callbacks cannot create a second
request after the form closes.

Provider request files are created inside fresh private directories only after
checking the temporary path's ancestors, ownership, mode and macOS ACLs. Open
directory and file descriptors must pass the same privacy checks as the journal
before any request bytes are written. Output sinks use this preparation too,
then become anonymous regular files so inherited service writers can survive
consumer cleanup. Unsafe temporary locations fail before provider invocation.
The journal capacity includes the worst-case JSON escaping of a complete
client recovery capsule and its envelope, including terminal observations; an
accepted large request cannot exhaust that capacity merely by gaining a result.

Consumer-generated lifecycle request IDs are limited to 1 KiB before intent is
accepted or restored. `profiles create` takes the ID as a command argument; the
bound keeps accepted IDs well below native argument limits. Large request
content and terminal metadata retain their separate wire and journal bounds,
and lost-reply recovery still asks again under the original ID.
