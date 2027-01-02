# Use Agent Interface

Start with the [installation guide](INSTALL.md), which covers native packages
and runtime prerequisites (see [Contributing](../CONTRIBUTING.md) to build from
source). Terminal sessions require tmux 3.4 or newer. On a Mac without one, the
app puts its own in place, at `~/.local/lib/agent-interface-tools/tmux`. If it can't,
first run says why and offers **Try again**. If first run finds an Agent Interface
Core older than 0.5.9, it names the version and the command that updates it. Agents and
their views belong to a workspace with a profile, served by a running Agent
Interface Core; a workspace without a profile holds terminals.

The opening animation leads to **Before you start**. Click or press a key to
skip the animation. **Replay the opening** plays it again. You can adjust
**Interface size** at the bottom right throughout setup.

Before you open a workspace, the app asks you to accept the
[Terms of Service](https://agentinterface.dev/terms/) and
[Privacy Policy](https://agentinterface.dev/privacy/). The screen sums them up:
agents run on your own machines under your own CLIs, accounts and permissions;
you review and are responsible for what they do; and the app is a preview,
provided as is. Nothing opens or starts until you choose **Accept**; **Quit**
closes the app. The app saves the version you accepted and when, in its
settings file, and asks again only when that version changes. Updating from a
version without this screen asks once. **Settings › General › Terms** links to both documents and shows the version
you accepted; on macOS, the **Help** menu links to them too.
Accepting covers the Agent Interface Core the installer adds.

If no library exists, the first launch creates one empty workspace. Add a tab
with **+**, Command-T on macOS, or Ctrl+Shift+T on Linux, then choose
**terminal** or pick a tmux session from its list. Opening an empty workspace does not start a
shell. To open another saved library, open Settings, choose **Open another**,
and select its folder. The shortcut is Command-O on macOS or Ctrl+Shift+O on Linux.

On a computer without a profile, first run with Agent Interface Core asks
which one it gets. **Set up a new profile** makes your first one. **Join a
profile from another machine** adds this computer to a profile you have
already: paste a join code from one of its machines and choose the folder its
work goes in, as under [Join a profile](#join-a-profile-from-this-machine). No
profile is made then; the joined one opens by itself, with the agents it has.
If this computer lacks something to start agents in a sandbox, and that is known
by then, the screen says what first, and **Open** goes on.
If it can't be opened yet, for example because its home is off, the screen says
why and offers **Try again** and **Continue with terminals**, which on a
first run opens a terminal at once. Until you choose
**Continue** on a new profile's name, **Back** or Esc returns to the question.
These screens work without a mouse: Tab and Shift+Tab move through the buttons
and fields, Enter presses the one marked, or the main button, and Esc goes back.

If Agent Interface Core says it’s being updated or restarted, wait a moment
and choose **Try again**. If you’re joining a profile, leave the page open.
It keeps trying with the code and folder you entered.

Choose a name for your new profile. Enter still submits the name after
you click beside the card. If this computer already has a profile,
setup uses it and skips the name step. Setup waits for the library to open
before saving your workspace. If the save fails, your profile is already
set up. Check that you can write to the library and choose **Try again**.
**Skip for now** takes you to the workspace where you can **Retry saving**
or **Discard** the unsaved change.

First run starts your first agent, the orchestrator, in Claude Code, Codex or
Antigravity CLI. After an install the step says **Checking…** for up to two
minutes, until Agent Interface Core has seen the tool; there is nothing to do
meanwhile. Under **More options**, the **Orchestrator** switch gives it
the orchestrator's role: the agent that speaks for the profile and may reach
beyond its own repository. It starts on; turn it off to start an ordinary
agent instead. Existing profiles are not changed.

On this step, use Up and Down to choose a tool, or Tab and Shift+Tab to
reach the tool cards, **Install**, **More options**, the sandbox help and
**Skip for now**. Enter or Space presses the focused button. Enter in the
name presses the main button. In your own instructions it starts a new line.
If you click beside the card, you can still choose a tool with the arrows
and press Enter to continue. If **Install** fails, focus stays on that
tool so you can press Enter to try again.

During sign-in, use Tab and Shift+Tab to reach the links and buttons.
You can still select and copy the sign-in text while a button has focus.
If asked for a plan, choose one with Up or Down. If **Cancel** has focus,
press Shift+Tab to reach **Continue**, then press Enter.
If the app picks up a code from the clipboard, choose **Send code** to
confirm it or **Not this** to dismiss it. **Type the code instead** opens
a field where Enter sends the code. Escape closes the field even if
you've moved to another control. Press Escape again to cancel sign-in.

When the tool you choose has no account in the profile yet, the button signs
in first, such as **Sign in to Claude Code**: agents use their own sign-in, not
the one from your terminal. Finish on the provider's page in your browser, and
the button then starts the agent. Where the app can't sign in for you, the agent
starts and asks in its terminal. When no agent can start in a tool on this
computer, the step says why under the tools. If Claude Code or Codex is too old,
or was installed in a way that can't run in the sandbox, the button updates it
with its official installer, such as **Update Claude Code**. Put anything else
right yourself, then choose **Check tools again**.

If the step says that a tool is installed but Agent Interface Core's service
doesn't find it, copy the command that fits how the service starts, run it in a
terminal where the tool works, then choose **Check tools again**. If you set
`PGHOST` or `PGPORT` for the service, set them in that terminal too: `service
install` takes them from there.

The agent starts in a sandbox. If this computer can't make one yet, the step
says what is missing and why, with one command that adds it. Choose **Copy the
command**, run it in a terminal, then choose **Check again**. Agent Interface never
runs it for you. If the step then offers **Restart the service**, choose it: only
then does Agent Interface Core notice the change. It asks first when agents are
running. If the step says to restart the computer, do that and open Agent
Interface again.

An older Agent Interface Core can't say what is missing, only that it can't
sandbox agents. **How to fix it** then lists the commands to run in a terminal,
and **Details** shows Agent Interface Core's reason. The step shows the same when
restarting the service didn't help. Fix it, then choose **Check again**.

**Copy** beside Agent Interface Core's reason takes it whole, to ask somebody or to
look it up.

Where an install, a start or a join failed for another reason, **Copy** or **Copy the
reason** does the same.

If a start was refused because the agent can't be sandboxed, no agent was added,
and Agent Interface Core's reason stands on the step. Do what it says, then
choose **Try again**. If Agent Interface Core also finds no Git or GitHub CLI that
agents can use, what to do about it stands below the reason. Do that first, then
choose **Check again**, or **Restart the service** where only a restart is needed;
after that you can start the agent again. If the step says that a tool agents need
in the sandbox is missing or can't be used as installed, this computer can make a
sandbox: put that tool right.

With an Agent Interface Core that supports it, the step then also offers
**Run without a sandbox**, but not after a start that such a tool stopped, and not
while Git is missing. An agent without a sandbox runs as you: it can reach every
file and sign-in you can, and only its tool's own permission settings limit it.
The switch is off until you turn it on, and it counts for that one start.

If a start went unanswered, **Try again** sends the original request, even
if you edited the name. To check it, Tab to **Earlier setups** and press
Enter. Tab to a saved request and press Enter to see its options. Escape
returns to the guide without changing the request. **Forget this request**
removes only that saved record. The request may already have run. Forgetting
it won't stop or remove an agent.

The first profile uses this computer’s Git name and email. To fill in missing
values, Tab to **Add** and press Enter. Type the name, then use Tab to reach
the email and **Continue**. Existing values stay unchanged. When creating a
separate profile, choose **Change** to use another identity.
You can choose **Skip for now** on the question, the Profile or the
Orchestrator step to open the workspace without starting an agent, where a new
pane asks what to open. Once the workspace has a profile, you can start an
agent later. Close its tabs and choose **Start your orchestrator**. With the
keyboard, press Up from the terminal and then Enter to reopen the guide.
An empty workspace offers it while its profile has no
agent, on the computer that is the profile’s Home. So does the profile's page in
**Settings → Profiles**, beside **Add agent**.

When the system asks for reduced motion, the scene and screen fades are
left out. On WSL, and whenever the
app is drawn in software, the scene and fades are left out and spinners also
hold still, so the app stays responsive.

Ordinary terminals and attached tmux sessions run on the same computer as the
app. In a workspace with a profile, agents on the profile's other machines open
in native panes too; see [Agents on other machines](#agents-on-other-machines).

## Navigate and use terminals

A **workspace** is a collection of tabs. A **tab** contains one or more
**panes**. Each pane holds a terminal session or a native view such as an
agent's card, Connections, or Documents, Sheets, Code and Videos.
A session is the running work shown inside a terminal pane; closing its pane
does not send a session-termination command, except for the shell a profile's
workspace opened for that pane (see Close Pane below).

Use the workspace heading to choose a workspace, then choose a tab. The saved
split layout contains actual sessions; click a terminal to type in it. Command-1
through Command-9 select tabs, and Command-Option-1 through Command-Option-9 select
workspaces. Command-[ and Command-] cycle panes; add Shift to cycle tabs.
Command-Option-Left/Right cycle workspaces, Command-Shift-Enter expands or
restores the selected pane, and Command-B focuses the sidebar. Navigation focuses
an already connected destination; if it is still connecting, click it when ready.
Command-V pastes clipboard text or copied file paths (Control-Shift-V on Linux),
using bracketed paste when the pane requests it. Drag files onto a terminal to
insert their full paths; spaces and quotes in names are preserved. If a path
to insert has a line break or another character that can't be pasted, nothing is
inserted and the terminal says so: rename the file or folder and try again. A drop on a
terminal's edge or on the line between its panes goes to the pane you were
typing in. On macOS,
you can also drag the floating screenshot thumbnail into a terminal. Temporary
screenshots and image-only drops are received as private temporary PNG files,
so the program in that terminal can read them.

For a sandboxed agent or an agent on another machine, drop files or paste
copied files or image data into its terminal. Agent Interface Core gives that
agent a private, read-only copy of each file, up to 32 MiB per file. Wait
for the quoted paths to appear before sending your message. The terminal
names any files it could not transfer and inserts only successful paths.
If the connection is lost meanwhile, it inserts none and says so.
Copies expire when the agent’s current launch ends. A watch-only terminal
cannot receive files. Plain terminals and local unsandboxed agents continue
to use local paths. If the app can’t confirm the agent’s destination,
check the profile and machine, then drop or paste again.

Keys follow the destination pane's application cursor and extended-key modes. Large text pastes and dropped notes stream in chunks, with one paste over 4 MiB queued or in flight per terminal view at a time; ordinary keys typed afterward wait in order behind an in-flight paste, and excess input when the queue is full is reported visibly; a scroll is only dropped.
Double-click a pane header to expand it, then double-click again or press Escape
to restore the layout. Its buttons and tabs take quick clicks as their own. Open
menus and dialogs handle Escape first. Scroll over a terminal to read its retained history. Shift-Page Up/Down moves a page;
Shift-Home/End goes to the oldest output or the live screen. Typing or pasting
returns to live output. Drag to select text; double-click selects a word
and triple-click selects a row. Command-C copies it (Control-Shift-C on Linux).
A selection stays on its output while the pane scrolls or new output arrives.
Drag past the top or bottom of a pane to scroll it while selecting, or scroll
and Shift-click to extend the selection to another point. Escape, typing or a
new click outside the selection clears it. Copies from recovered screens
currently retain their displayed row breaks, including wrapped lines.
Discarding old history, recovering the terminal or switching screen buffers clears the selection.
Command-F (Control-Shift-F on Linux) finds text in a terminal, in its retained
history too. It shows the newest place first, or the nearest above what you are
reading; capitals make no difference. Enter or Up goes to the one above,
Shift-Enter or Down to the one below. Escape closes the bar and leaves the place
selected, so you can copy it. Text that a program broke over lines by itself is
found only a line at a time, and a program that fills the screen and keeps its own
history, such as a pager, is searched only as far as you see it.
Hold Command (Control on Linux) over a web address to underline it, and click
to open it in your browser. This also works in programs that take the mouse. An
address that fills its row opens with the rest of it in the next one; if a
program broke it elsewhere, only the underlined part opens. One that is cut
off at the pane's edge, or that has letters such as ö in it, is not underlined
and does not open.
For programs with mouse reporting enabled, hold Shift to select text locally.
Ordinary clicks, drags, requested pointer motion and wheel gestures reach the
program. Each drag stays with its original pane; only one held-button gesture is
forwarded at a time. On macOS, either left/right release ends an active left/right gesture;
simultaneous left/right button chords are unsupported.
Hold Shift to keep scrolling local to the native viewer.
Command-N or **New Window** opens another native window on the current library,
with independent navigation and terminal connections. Closing one leaves the
other windows open. Command-O (Ctrl+Shift+O on Linux), or **Open another** in
Settings, chooses another folder containing `layouts.db`.

You can select and copy text in decisions, including expanded details and
history, account dialogs, usage figures and agent details.
Text in these views, skills, policies and record readers supports drag selection,
double-click word selection, and Command-C to copy (Control-C on Linux).
Command-A selects the document text (Control-A on Linux). **Copy Markdown** in
a skill or policy copies its whole text. The Edit menu offers Copy and Select All; on macOS
these also work with selected text inside HTML Documents.

## Find work and change appearance

The window follows the Quiet Instrument design ([design language](../DESIGN.md)).
The workspace icons at the bottom scroll horizontally when they do not fit.
The agents list shows at most seven rows at once, with agents needing you
first, then working and starting agents; scroll to reach the remaining
agents. Each row shows the name and its status symbol. When messages wait
for an agent's terminal, its view shows how many; when Agent Interface Core holds
them, hovering the agent's row says why. Agent Interface Core reports a change
within about a minute.

The navigation panel on the left stands on the window, the full height of it. It
shows the current workspace (click it for the workspace menu) with its tab count
and profile, its tabs, and, in a workspace with a profile, the **AGENTS**
section. **Jump** (Command-K) finds tabs, panes, agents and commands across
every workspace. When Enter opens the finder or the profile picker from Jump,
release it and press it again to choose a row.
Parts of words are enough, in any order: `ri spl` finds
**Split right**. Each group shows its best answer first, and an agent is found
by its machine too. An offline agent is listed once you type, after those that
run; choose it to open its pane, which offers **Resume** and **Start new**. Each tab shows a small picture of its panes, coloured where an
agent needs you or is working. Pinned tabs stay at the top in a shaded block,
which scrolls only when the window is too short for it; the rest scroll under them once twelve tabs are in sight, and **New tab** stays
below. When a tab that needs you is scrolled out of sight, an arrow at the end
of **New tab** brings it back into view. Hold Command (Alt on Linux) to see the
keys of the first nine tabs. Hover a tab to pin it or close it with **×**; a
pinned tab shows a pin that unpins it instead and is never closed. You can also
drag a tab into the pinned block to pin it, or out of it to unpin it. The **+** at the end of the workspace row starts
a new workspace. The AGENTS section lists agents needing you first,
each with a state symbol. When the panel narrows, the heading keeps the
number of agents that need you. Other status messages appear only if they fit
beside **AGENTS**. While you drag a note, the heading reads **DROP ON AN AGENT**.
Click an agent to show the tab holding its session,
in this workspace or another one of the same profile;
an agent no pane shows opens in a new tab named after it,
and clicking an offline agent opens its menu with **Resume** and **Start new**.
The section lists an offline agent only while its reviews or swarms go on, or
while its browser asks for you. Jump finds the others by name. With nobody
active, the section also says how many agents are offline, as in **No active
agents, 1 offline**; click that to see them in Team.

If a session ends before you choose **Stop agent**, the notice says no
session was running. If Core confirms it cleared a previous session record,
the notice reports that cleanup instead.

Beside an agent or swarm member, a triangle counts running background runs
and a clock counts queued runs. A ring with pause bars means the agent waits on
its own runs between turns, and its row says how many. Under an agent, a running
script shows a prompt with a blinking cursor and a running review a pulsing dot. If the panel is too narrow for a count, hover
over the state symbol to read both counts. Offline rows and agents with no runs show neither count.
An agent on another machine has that machine's name beside its own. In a narrow panel
the agent's name shortens before the machine's: hover over the row for the whole
name, and over the machine for its whole name and when it was last seen.
What an agent started sits under it: its reviews, running or queued, its
other runs that Agent Interface Core keeps a view of, such as research, its
browser by its page's site, and its swarms with their members, each member
shown by its name without the swarm's. Beside the name, counts of running reviews, swarm
members and browsers stay in view while the agent is folded. Click the arrow
to list what is under the agent; a swarm has its own arrow for its members.
Click a run that has a view to watch its output read-only in a new tab
or in the pane already showing it. This also works for agents on another
machine in the same profile.
When Agent Interface Core reports a swarm’s stage, hover over the swarm's row to read it.
**Developing** shows elapsed time against the expected duration. **Ready to merge**
shows the swarm’s place in the queue. **Merging** shows the current merge step
and time against the lock limit. Either timed stage reads **overdue** after its
limit. **PR open** awaits verification by the initiating agent. **Stalled** shows
the reason. While a swarm merges, a merge symbol also stands before its count.
**Merged** means the pull request has landed. Once the swarm ends, its row disappears.

Click a running swarm to show it in a tab named after it: the
agent that started it on the left and its members tiled on the right.
The tab closes by itself when the swarm finishes, unless you renamed it,
pinned it or added a pane of your own. A swarm stays grouped under the agent that started it
while that agent is offline, for example during a restart.
The bottom row switches workspaces with one click (right-click for options,
including **Choose icon…**, which also offers **Show number instead**) and opens Settings. Drag the panel's right edge to
resize it. The button beside the workspace name collapses the panel to a
narrow rail: the workspace tile (click it for the workspace menu), the tabs by
number, the agents that need you or are at work and how many others there are,
Connections and the workspace switcher. The button under the tile expands it
again, and the app keeps the choice. Panes are cards; a terminal pane's header
names what runs there (Settings shows headers always, on hover or not at all)
and a view draws its own. The focused pane has an accent ring and the others
are slightly dimmed; a pane that needs you has an attention border instead.
While you rename or attach, the status row shows the action on the left
and as many key hints as fit between it and the groups on the right.
A failed save shows **Retry saving** and **Discard**.

In a workspace with a profile, the status row also opens quick views over the
panes, in groups. After your presence at the left, **For you** holds
**Decisions**, **Responses** and **Notes** (which shows without a profile
too); at the right, **Fleet** holds
**Plans**, **Activity**, **Interactions**, **Usage** (and **Team** once you
switch it on) and **Reviews** (where Agent Interface Core keeps them), and **Setup** holds **Access**, **Skills** and **Policies**. A group starts at a divider: click it to fold the group to its
name, with the sum of its counts, and click the divider or the name to unfold
it; drag a divider toward its group to fold it, or away to unfold it. While a
view of a folded group is open, the name says which, such as **Fleet ·
Interactions**. When the window is too narrow for the whole row, groups fold
by themselves from the right, Setup first, then the Fleet, then For you, and
when even that is not enough whole groups leave the row in the same order; your
presence stays, and a group you just unfolded keeps its place. If **Fleet** or
**Setup** is still too wide, scroll sideways over the group to see the rest.
Use the sliders button at the row's end to edit the row in place. Click a
view to take it out of the row or put it back,
switch the panel's **Agents** and **Connections** sections on or off, then
choose **Done** or press Escape. **Settings → Status row** shows the same
choices by group, reorders a view by dragging it within its group, and chooses
whether the row shows your presence. A view taken out of the row closes if
you opened it from there; a link or decision that needs it still opens it.
Beside **Decisions** is how many decisions, machine join requests, and agents'
site sign-in and command requests wait on you, and beside **Responses** how many responses you have not read; both are
read about every half minute while the window shows. Click one to open it and
again, the down arrow in its corner or Escape to close it. It stays open while
you work beside it: click a pane, the sidebar or a note and that takes your
typing, with the view still on top, across workspaces and tabs, until you close
it or the workspace's profile changes; click in the view to type there again.
It opens again where you left it, except **Access**, which is read afresh each
time. Drag a quick view or the notes pad by its header to move it, or
by an edge or corner to size it; it stays where you put it until you quit.

**Notes** opens the notes pad, in any workspace, with or without a profile.
Notes are kept on this computer as you type, beside the settings, and the
newest edited comes first. The list shows each note's name. Search the list,
start a note with **New note** (or, when no note matches, press Enter in the
search to start one named as you typed), and delete one with the bin beside
its name, which shows on the open note and on any other under the pointer;
**Undo** brings it back for a few seconds. A long note scrolls under its name,
which stays in place: a line under the name and a fade mark text above, a fade
at the foot marks text below, and a thumb at the edge shows where you are. The panel button beside
**Notes** hides the list, leaving the open note's name as a chip to drag. To
send a note to an agent, drag it from the list (or the chip) onto the agent in
the Agents section: it goes through Agent Interface Core as a message from the app,
the list then says which agent it was sent to, and the note stays in the pad.
When the agent can't be reached, or it is unclear whether the note arrived, the
pad says so under the list until something else happens there. To give a
note as context instead, drag it into a terminal or a Document's conversation:
its name and text are pasted where you let go, and nothing is sent until you
send it yourself. A terminal accepts a multiline note only when the program
at the prompt takes pasted text as a whole. Otherwise the first line could
run immediately, so the pane refuses the note and explains why.

To add a screenshot or other image, paste it or drop its file on the note’s
text. You can add up to 10 images at once. On Linux, drop files instead of
pasting copied files. A marker such as **[Image #1]** appears at the caret.
When the app saves the image, a thumbnail appears below the text. If the
save fails, the marker disappears and the pad explains why. Delete the
marker to remove the image from the note.

In an ordinary shell or with an unsandboxed agent on this computer, each
image in a dropped note becomes a quoted file path. If the agent is
sandboxed, runs elsewhere, or its mode or location is unknown, the terminal
or Agents list refuses the whole note. Paste or drop the images directly
into the agent’s terminal instead. For a tmux session you attach to in a
profile, the app needs a recent agent list to check where image paths can
be used. If that list is unavailable, try again after the profile reconnects.

A Document conversation that accepts images attaches them in order if
they all fit (up to four per message). Otherwise the draft includes their
file paths.

If a note fails to save, the pad shows **Not saved** and the reason under
the list until a save succeeds. When you quit from the menu or shortcut, or
close the last window, the app tries to save pending note edits and, if saving
fails, asks you to **Retry save**, **Discard and quit** (or **Discard and
close**), or **Cancel** even if the notes pad is already closed. The app cannot
stop a Dock quit or logout. It tries to save once more, but unsaved edits may
be lost.
When another copy of the app has written the notes file since, that file is
kept beside it as `notes.json.replaced-<seconds>` (with `-1`, `-2` … added
when that name is taken) before this copy saves.
Escape closes the pad; a search with text in it is cleared first.

In a workspace with a profile, the status row also starts with your presence: **Active** (green dot) when you are at the desk, **Reachable** (amber
dot) when you are away from the app and supervisors can contact you through
configured channels, such as Telegram, when a decision needs your attention, or
**Quiet** (moon) when you are unavailable and nothing is forwarded. Click it to
choose another. Presence belongs to the profile, so you can be Active in one
profile and Quiet in another, and the row follows a change made
elsewhere, such as with `agent-interface presence`. The app never guesses your
presence from what you do, and what each state changes is up to Agent
Interface Core. Without an Agent Interface Core that supports presence, it is not shown.

A terminal pane's header shows who is in it on the left and, for an agent,
what it runs on at the right: the account it runs on, for an agent on this
machine whose account Agent Interface Core knows, with what is left on hover and in the attention colour while the
account is low; the mark the agent's CLI shows in its own terminal, named on hover; and
a shield, with a check when the agent's running session is sandboxed and a
cross when it is not; for an agent that is not running, it shows how it is set
to start. A change to that setting applies from the agent's next start, and so
does a change of account. Until then the shield stays with the running
session and its hover says both, such as **Running sandboxed, unsandboxed from
next start**. Where Agent Interface Core doesn't say which mode the session
runs in, the shield is plain and says **Running mode not known** with the mode
of the next start. The agent's card says the same under **Mode**, as do its
**Sandbox** row in Access and its row in Usage's Agents tab.
Double-click a pane header to expand it, then double-click again or press Escape
to restore the split layout. Two quick clicks on a button or tab in the header are
two clicks on it, and leave the pane as it is. Expansion belongs to that tab: switching tabs leaves
their own layouts unchanged, and returning restores the tab's previous view.

Settings (Command-comma) opens lifted over the window, as tall as the page it
shows, with General, Appearance, Status row, Shortcuts, Agents, Profiles and
Pro pages; in a narrow window its pages are a rail of icons. Escape, its close
button or a click beside it closes it. It offers a theme, the interface size,
the terminal text size (9 to 24 pt), whether panes show headers (**Always**, **On hover** or **Off**) and editable shortcuts;
changes apply to every window at once and are saved in
`$XDG_CONFIG_HOME/agent-interface/settings.toml`, or
`~/.config/agent-interface/settings.toml` when that variable is unset.
With the app open twice, each copy saves only what you changed in it; the other
one shows the change when it is started again.
Settings reopens on the page you last used while the app keeps running, and the
main window opens at its last size, maximized if it was maximized when it closed.
Settings works without a mouse too: Tab and Shift+Tab move through its pages,
buttons and fields, and Enter or Space presses the one marked. While you edit a
theme's text, Tab indents and Shift+Tab leaves the text.

In **Settings → Profiles**, choose **New profile** (or **New Profile…** in the
application menu) to create a profile, or open a profile to manage it. Every
profile after a computer's first keeps its work in a folder of its own: type
its full path under **Workspace root**. Agent Interface Core says when one is
needed, when the folder can't be used, or when another profile on the computer
still lacks one, which you set on that profile's page under **Folder for this
profile's work**. A profile's page begins with its **Machines**, where **Get a join
code** adds another computer, and ends with **Connect with another profile**, its
ID for connection requests (when supported), which is not a join code. Between them it shows **CLI accounts**
(**Open Usage** for accounts or **Assign accounts** for agents), **Open shell**, **Folder for this profile's work** (the profile's workspace
root on each of its machines, this one and any other that is connected; machines
of the same name also show the start of their IDs, here and under **Machines**: **Set the folder** or **Change** takes a folder, **Check** asks
Agent Interface Core whether the folder exists or can be made, which other
profile's root it overlaps, and which agents, grants and settings it would
leave outside, each with a choice of **Forget**, **Keep read-only** or
**Leave out** as Core offers them, and **Set folder** appears once each has an
answer; typing another folder and checking again is always a way out. **Forget**
removes the agent or the grant from the profile; an agent's private folder and
your project files stay. While
no machine of the profile must have a root, **Use Flexible** takes the profile
back to having none, once you confirm it. A Dedicated profile's new terminals
start in the machine's workspace root; a Flexible profile's start in the folder
chosen for each machine under **Machines**; a split usually keeps
the folder of the pane it splits), **Secrets**
(the sign-in values Agent Interface Core itself uses, such as its GitHub
token: **Set**, **Replace** or **Remove** each one it lists. They are one set
for the profile, kept on its home machine only, and never shown back. Secrets
for agents' own programs are not stored here),
**Machines** (shared by the whole profile: the same list on every machine), and **Add agent**
for local and online remote machines. **Add agent** lists installed tools that
Agent Interface Core can launch on the selected machine, including **OpenCode**
even though it isn't a choice for the first orchestrator. The profile's **⋯**
menu opens **Earlier agent setups** to inspect or clear unfinished starts.

An agent's name has letters, numbers, **-** and **_**; a dot in the folder's name becomes
**-**. It is used once in a profile. If an agent on another machine has the
name you give one on this computer, the form says so, and the new agent may get a
number, such as **worker-2**. While that machine is offline, choose another name.
On another machine you can't use the name of an agent that is somewhere else.

If this computer lacks something to start agents in a sandbox, **Add agent** says
so under **Start**, with one command that adds it. Choose **Copy**, run it in a
terminal, then choose **Check again**, and **Restart the service** if it offers
that. You can choose **Start** before that is done, but Agent Interface Core may
refuse it; only while the service restarts does it wait. Of another machine you
choose, the form can't tell. After a refused start the page says why, and shows
under **Try again** what this computer still lacks. **Try again** brings the form
back as you filled it in.

Open **Settings → Profiles → Saved requests** to check a profile creation after
closing the app. An unanswered create shows **Outcome not yet confirmed**.
Reading it sends nothing. **Try the same request again** resends it using the
original request ID.

**Who agents act as on GitHub.** Agents reach GitHub through Agent
Interface Core, as one of two identities: **Bot**, the profile's GitHub App, whose
tokens GitHub narrows to each agent's repositories, or **You**, your own
account with the `GITHUB_TOKEN` secret. With **You**, what agents write on
GitHub appears as yours, and their searches, notifications and granted
repositories read with your token, so they read what it reads. Agent Interface Core
refuses their writes to repositories granted **Read** or not granted, pushes to
repositories granted **Read + issues**, and writes naming no repository. Other
writes carry your token, so **Read + issues** doesn't stop code changes through
GitHub's API: your token's own scope is the only limit there, and a
fine-grained token narrows it.
**Automatic** picks the bot when the GitHub App is set up, else you when your
token is stored. Only the profile's owner can change it. Choose it, set up the
App, or sign in with your own account, in **Access → GitHub**.

**Interface size** (75% to 200%) scales the whole window, terminals included,
on top of the display's own scale. Use it when a screen draws the app too
small or too large, such as a 4K display under WSL.
A window too small for the size you choose grows, as far as the screen and your
window manager allow. **Themes.** Settings ›
Appearance groups themes into dark and light previews. It includes the two
defaults, twelve popular themes (Dracula, One Dark,
Tokyo Night, Catppuccin, Nord, Gruvbox, Solarized, GitHub and One Light) and
your own. Click one to use it everywhere at once. **Customize…** copies the
chosen theme into a JSON file of your own and opens it in the editor (for your
own themes, **Edit JSON** opens it in the editor), where
you can change any colour, the interface and terminal fonts, type sizes and
spacing; Command-S (Control-S on Linux) saves and applies it, **Revert**
restores the editor's last saved text, and the editor
shows a mistake, marking its line when it can. Choose **Import → From VS Code**
to bring in the active theme when the app can find it, or **Import → VS Code
theme file…** to choose a file. Your themes are files in `agent-interface/themes/` beside the
settings file; [Write a theme](THEMES.md) describes their format and tokens.
Some terminal programs choose their own colours when they start. If their
colours remain from the previous theme, finish the current work and restart
that program when convenient; changing the app theme does not restart running
sessions. In **Settings → Shortcuts**, commands are grouped by Workspaces, Tabs
and Panes, with separate Navigation, Terminal and Application groups. Click
a shortcut's keys and press the new ones. Changes apply and save
immediately; Escape or a second click stops editing. A conflict is shown beside
the shortcut. Changed rows offer **Reset**, and **Restore default shortcuts**
at the bottom resets them all. Dimmed rows (**Fixed** on hover) cannot be changed in this editor. If a new
Close, Detach or Find text default conflicts with a saved shortcut after an
upgrade, your saved shortcut wins; the new command shows **Not assigned** until you choose
keys for it. **Settings → Agents** holds the **Show agents in the panel**
toggle (the same library setting as **Agents** in the status row's editor) and a
legend of the agent state symbols.

To investigate a problem, open **Settings → General → Diagnostic logging**.
**Off** disables optional diagnostic records. **Warnings** is the quiet default; it
also records when an agent's start fails, where you asked for it and how long it
took, but not the reason shown. **Debug** records startup, terminal lifecycle,
layout and settings saves, and provider availability. **Trace** adds timings and
outcomes for individual connection and refresh operations. The selection applies
immediately and is saved for later launches, including opening the app normally
from the desktop. Development builds also default to Warnings; verbosity is
always an explicit choice. You can set `logging = "debug"` or `logging = "trace"`
in `settings.toml` before launching; `logging = "warn"` restores the default and
`logging = "off"` disables diagnostics. An Off launch creates no log files.
Switching Off stops new records; records already queued may finish writing.
Existing files remain until you delete them.

Logs stay on this computer: `~/Library/Logs/Agent Interface` on macOS, or
`$XDG_STATE_HOME/agent-interface/logs` on Linux (default
`~/.local/state/agent-interface/logs`). Settings shows the actual location.
`events.jsonl` holds the newest newline-delimited JSON records; numbered files
hold older records. Four files of at most 4 MiB each bound disk use. Reports do
not require logs. You may choose to share selected diagnostics privately when
they help explain a problem, after checking them for private information.
Nothing is uploaded automatically. Events are designed to record identities,
status and timings rather than terminal contents or request bodies. Debug and
Trace can reveal identifiers, paths, error context and workflow information;
enable them only when that local retention is acceptable. Inspect files before
sharing and delete them when no longer needed. There is no universal secret
scrubber. Settings reports unavailable logging, failed writes and dropped records.
A forced process termination can lose queued records.

Off does not remove saved layouts/settings, setup requests and resumable progress,
tmux terminal history, or data retained by Agent Interface Core and agent harnesses. Those
are functional data with their own lifecycles. Operation errors remain visible.


**Close Pane** (Command-W on macOS, Ctrl+Shift+W on Linux) removes only the focused
pane after saving. Closing the last pane closes its tab; a pinned tab keeps its
last pane. **Close Tab**
(Command-Shift-W on macOS, Ctrl+Alt+Shift+W on Linux) removes the whole selected
tab and detaches its clients; a pinned tab is not closed until you unpin it. Closing the last tab leaves the
window open. Use the window close control or **Close Window** in the application
menu to close the whole window. Ordinary shells keep running; external sessions
retain their own tmux lifetime policy. In a profile's workspace, closing a pane or
tab ends the shell the profile opened for each pane, and asks first while a command
is still running in one.

**Policies**, in the status row, lists the whole policy library beside the
policy you open, the first one open until you choose another. **Find a
policy** searches the list, and **Given to**, at the header's end, narrows it
to what one audience receives: everyone, a role, a swarm role or a tag. The
open policy says whom it is given to under its name; choose one of those to
list what that audience receives. Its file, its size and whether it is
built in are at its foot. When the quick view is narrow, the list and the open policy take
turns. The list keeps each policy once with every scope it
is given to: **Universal** (every agent or every agent outside a
swarm, whatever else it names, or more than one role with no tag), **Core
roles** (one role with no tag, with or without swarm agents), **Swarms** (swarm
agents only) and **Coding & domains** (a tag, with any role or swarm scope),
then the amendments,
those given to no one, and last the base brief every agent's policies are placed
in, when it has words of its own. An amendment is not a policy: it is a short text added after
the policies to the brief of every agent started in one runtime or with one
model, and its row says which; set one with `agent-interface templates amend`.
Open **Policies** → **Core roles** → **role-reviewer** to read the built-in
review policy. By default it goes only to reviewers, including independent
reviews and persistent agents with the reviewer role; adding a scope gives it
to the agents that scope matches as well. Choose **reviewer** under **Given to**
to see what reviewers receive. Edits apply to independent reviews requested
afterwards and to reviewer sessions started afterwards.

Opening a policy or an amendment reads its text. To change a policy, choose
**Edit**, change its text in place of the policy's text and choose **Save**;
the list stays beside it. Choosing another policy or audience while the draft
has changes asks whether to discard it first. If someone else changed it,
**Compare current text** shows their version alongside your draft. Save again
to replace that version, or cancel and confirm that you want to discard the
draft. If Core cannot confirm a save, the app checks the current text. It
keeps your draft open unless the saved text matches.

**Versions** lists changes newest first, with when and by whom. Choose
**Read** on a version to read it, then **Back** to return, or **Restore** to
open the editor with that version's text: **Save** makes it current again. An opened policy of your own
has **Delete**: once you confirm, it is given to no one and leaves the list,
and its earlier versions stay readable. A built-in policy whose text you
changed has **Restore default** instead, which brings back Agent Interface Core's
text.
A built-in policy still at its default has neither. Opening the base brief shows its own words
with the place where an agent's policies go marked between them. A tag's pill
says how many agents carry it. In an agent's Policies section, a base brief with
no words of its own says so when opened: that agent's brief is then its policies
alone. An agent's Policies section shows what
that agent receives at its next start, in order, with each text's size; an
amendment for another runtime or model is listed as not applied. Give a
policy to more agents with `agent-interface templates give POLICY SCOPE`.

Open **Skills** in the status row to browse the team’s skills. **Shared**
groups the skill catalog by tag, those every agent loads first. Open a
shared skill to see who loads it under its name, with how many agents carry
each tag. **Repository** lists skills kept in projects, and **User-level**
lists those in the user’s own CLI folders. **Find a skill** searches the
list. **Add skill** adds one to the shared store.

When Agent Interface Core supports it, **Runtime** groups read-only skills
by CLI and source. It lists skills built into the CLI, synced from the
signed-in account or supplied by plugins. Like **Repository** and **User-level**,
it samples previews from up to 32 agents. A notice explains when Core can’t list a
source. A missing group doesn’t mean the source has no skills. Core shares
only a runtime skill's name and description, so choosing one shows those
alone.

Open **Skills** on an agent’s card to preview its **next start**. The preview
can’t tell you what the current session has loaded.
**Will load** means the CLI expects to load that skill.
**Suppressed** means it will skip it for this agent. **Not known** means
the preview can’t tell you, or the app doesn’t recognize the source.

Other quick views in the status row show the rest of a profile's state:
**Team** groups agents by lead (a card for each agent others answer to,
with those agents beneath it), tag or (on multi-machine profiles) machine.
Team, Access and the sidebar share one agent list of up to 4 MiB per profile.
A swarm's agents come and go with its work, so they are not listed here: find
them in the navigation panel under the agent that started the swarm, and in
**Activity**. A row shows an agent's state, name and CLI; hover over its name for
its state in words, what it waits on, its tags, machine and folder. A stopped
agent's row offers **Resume**, and the menu at a row's end holds **Open its
card**, **Start a new session** for a stopped agent, and **Restart (new
session)**, **Restart (resume)**, which goes on with its conversation where that
can be resumed, and **Stop** for a running one. After **Stop**, there and on an agent's card,
choose **Stop agent** to confirm, or **Keep** to leave it running. You can stop an
agent that is still starting once it is listed as running; Core does that as soon as
the start has ended. While an agent's
machine is out of reach, or has not reported it yet, neither calls it stopped or offers
to start it, and both say why.
Above the rows, one line for each agent you started, stopped or restarted there
says how that went, until you close it with its **x** or do something else with
that agent. The line stays with its profile when you switch workspaces.
While Team follows a restart you requested there, it hides both **Restart**
choices for that agent so you can see how the first request ends.
If you close it while waiting, the request continues and the line stays closed
even if Core refuses it.
In Team, Plans and on the agent's card, the **Starting** or **Resuming** message
goes away once the agent runs, however it was started. When that takes longer, the
message says that the agent is still starting; so does the status row after a
start from the agent menu, until Agent Interface Core answers. If the CLI exits before
the agent comes online, the message shows the reason Core reports, in the status
row too.
In Team and on the agent's card, what **Stop** left goes once it is known whether the
agent runs, and what a restart left once it has worked; one that failed says why,
and that stays, as does a stop or restart that was refused or couldn't be
confirmed. If Core refuses because the registration changed, the reason
stays until you close it, act on that name again or act on the renamed agent.
Other lines go when
the agent is no longer registered under that name, including after a rename.
Option-click (Alt-click on Linux) also opens a registered agent's card in a
pane, with its status, background runs, connections, skills, next-start
policies and usage;
**Activity** shows which agents worked over **Last hour**, **Today** or
**7 days**, and when. Agents that need you come first, then those working,
then the rest by who worked last; an agent that did nothing in that time is
not listed, and one on another machine names it. **Today** starts with the
first work after the last long break, not at midnight, and covers a day at
most. Each agent's line shows where it worked and where it waited on you,
with a thin strip under it while agents it started were working. A row that
ran something counts it under the agent's name and opens to it: its swarms by
name (a running one lists its agents, and older finished ones fold into one
line), **Reviews**, **Browser** (the signed-in browsers it held) and **Runs**
(commands run for it with your sign-ins), failed ones in the attention
colour. Point at any bar to read when it was and how long it took (one
holding several, too close to show apart, lists each), and at a running
swarm's agent for its role and exact model; and
**Usage** shows the accounts each CLI is signed in to on one of the
profile's machines at a time. The machine shown is named beside **Usage** in
the header; choose it to list the profile's machines, each with how many
accounts it keeps and how many need you, and pick another. Both tabs follow
that machine. The same menu names the profile: check it and the machine
before signing in. To see a different profile, choose **Switch profile…**,
then **Open Usage** on that profile in **Settings → Profiles**. If the machine
list fails to load, **Retry** asks Core for it again. Until then, Usage keeps
the last list or shows just this machine if it has no list yet.

The **Accounts** tab lists the machine's accounts under each CLI, one line
each: what is left of the session, what is left of the week, and when it
resets. A figure turns to the accent colour when little is left and to the
attention colour when nothing is; a faded one is an older reading. Point at a
figure or a reset to read the whole of it, the exact time included. When a
provider limits some models apart from the rest, each group of models has a
line of its own under the account, named as the provider names it. Core
raises an alert for a group that is low or used up, naming the model when
known and the agents set to use it, only while an agent is set to use those
models; the group's name is in the attention colour while that alert stands.
An account with nothing to show says why in a few words (**No limits
reported**, **Not read yet**, **Not read**, **Signed out**), with the rest in
its tooltip. In a narrow pane the figures and the reset are written under the
name instead, with the same tooltips.

Click an account to open it in place: its login as the CLI reports it (or
**Signed in** or **Signed out** when Core has no name for it and knows which),
what to do when it is signed out, when Core checked it, and each agent's
share of its use this week. Several agents can use the same account, and Core
may show their shares where the provider reports no limit. Click it again, or
press Escape, to close it. The **⋯** at the end of an account's line holds
what you can do with it: **Make default**, **Rename** (Agent Interface Core
names a new account after its CLI, and you can rename it at any time),
**Renew login** or **Sign in again**, and **Remove**, which asks once more
under the account's line before anything is deleted. **Refresh**, the arrows
in the header, asks Core to check this machine's accounts with their
providers. The arrows return to normal when the check finishes, even
when Core reuses recent readings.
Agent Interface Core doesn't take over a login a CLI already had on a
machine. Where a CLI's agents have no account Core keeps yet, the CLI's
accounts say **Sign in to … once** on that machine and whether its agents
keep working until you do. Where Core hasn't confirmed who every account
is signed in as, the accounts keep working and Usage says so. If some were
added before Core recorded that, run `agent-interface runtimes
migrate-sign-ins --apply` on that machine: waiting doesn't record them. If
Core can't say
which CLIs need a sign-in, Usage says so with **Retry** and asks for none.
An agent's pane header shows the account it runs on, even on another
machine. When that account is signed out, or the agent's CLI has no account
on its machine yet, the header also offers **Sign in** where the app can
sign in there. Where it can't, the header of a signed-out account offers
**Usage**, which opens on that account and says what to do. **Sign in** is a
shortcut: it opens Usage on the agent's machine and runs the same sign-in
dialog, and the CLI's own login in the terminal works as before. You do not
need to stop running agents before signing in. If other agents share the
login, the dialog names them first and notes that signing in to a different
account moves only this agent. If the agent's account or who shares it
changes before you continue, the dialog shows the updated details and waits
for you again. Once Usage has read that machine's accounts, the dialog shows
the account by name. If Core then starts a sign-in for a different account,
the dialog hides it and says whether Core confirmed cancelling it; one it
couldn't confirm may run until it expires. Renewing the same login confirms
the renewal. Signing in to the CLI's first account on that machine makes it
the CLI default there without asking **Who uses it?**. Signing in with a
different provider account moves only this agent, leaving other agents and
the CLI default unchanged. The dialog then reports whether the agent's
session restarted on the new account, is still waiting to restart, failed to
restart with the account saved, or could not be confirmed. If the agent is
pinned to an account its machine doesn't have, change the pin on the Agents
tab. The Usage dot counts what needs attention on the profile's machines
that are connected; a machine that is away is left out, even while one of
its agents' panes is still shown.
Every agent runs on a managed account, sandboxed or not. On the Agents tab,
an agent with no default and no account of its own shows **No managed account
selected**, and one running before Core has confirmed its account shows
**Current account unknown**.

The **Agents** tab groups the selected machine's agents by CLI. Each row
shows the agent's name and its share of the week's use. Open the menu
under **ACCOUNT** to choose the account for its next start. An agent
following the default shows a small arrow there. Point at a row to see
the agent's mode and how much is left on its account. If agents with no
fixed account or pending changes used nothing this week, they may share
one line at the bottom of the list. Click it to see them. When the machine
is offline, you can still see the last list but can't make changes.

Each CLI has one **Default** per profile and machine. The first account you
add becomes the default. To change it, choose an account beside the CLI's
name on **Agents**, or open that account's **⋯** menu on **Accounts** and
choose **Make default**. The same menu offers **Remove**. A top-level
orchestrator can also choose another default. Only you can set up
automatic switching.

On **Accounts**, turn on **Switch the default automatically** under a CLI's
name. It starts at **95% used**. Choose the percentage to change it.
The switch appears when the profile's home supports it, Core can read the
CLI's usage and the selected machine has at least two accounts for it.

When a fresh reading reaches that percentage in any account-wide window,
Core makes the least used eligible account the default. For a provider
without account-wide windows, Core checks the fullest window across all
groups. **Next** shows which signed-in account has room now. Core skips
accounts without a reading and counts a window that has reset as unused.
If no other account has room, Core keeps the default, shows the usual
alerts and checks again on the next reading.

The rule stays on after a change. If you choose a default that has
already reached the threshold, either tab warns you that Core may switch
again at the next reading. **Accounts** shows when the default last changed
and who changed it or which percentage triggered it. When automatic
switching is off, it hides the last change if you made it yourself.

Running agents finish on their current account. Agents that follow the default
take the new one at their next start. Fixed accounts stay fixed. While
a machine is offline, you can see its last known setting but cannot
change it.

To reuse a login, open **Agents** or choose **Assign accounts** in the
profile’s settings. Choose the agent's machine in the header and find the
agent under its CLI. Where Core manages a CLI's accounts in both modes,
sandboxed and unsandboxed agents choose from the same list; the tooltip of
**ACCOUNT** says so only when that holds for every CLI with agents on the
machine shown, and otherwise each agent's own tooltip says what applies to
it.

- **Same as** names the agent that started the swarm. The account below
  it is the one the member will use at its next start. Expand the unused
  agents to see members that have used no quota this week.
- **Use default** shows the CLI’s default when one is set.
- **Always** followed by a name keeps that account fixed, even if you choose
  today’s default and the default changes later.
- **Source unknown** means Core didn't say how the next account was chosen.
- To clear a fixed account, choose **No fixed account**. The agent can then
  follow the CLI default or inherit the account of the agent that started
  the swarm.

Changing the assignment requires no new sign-in. Changes apply at the next start.
When the running account differs, the row marks the chosen account **after
restart**, and its tooltip names both accounts and what is left on the one
the agent runs on now (or starts on next when stopped). If Core
cannot verify the current account, the tooltip says so. **Restart now**, in
the same menu when available, starts a fresh session. Leave the agent running
to keep its current session. While a change to the agent's mode also waits for a restart,
**Restart now** isn't offered: choose **Restart (new session)** in the agent's own
menu to apply both, or undo the mode change.

Only use **Add account** for a new login: the button in the header, or the
**+** beside a CLI's name on **Accounts**, which starts with that CLI already
chosen. Where supported, choose which machine keeps the login, then the CLI. The app opens the provider's
sign-in page in your browser. If no page opens, choose **Copy address** and open
it in any browser. The new account is named after its CLI:
use **Rename** in Usage afterwards to change it. An account added from the
terminal or from an agent's pane appears in Usage by itself and says where
it came from. Under a CLI's accounts, Usage notes what limits it on that
machine, such as running without a sandbox or not reporting usage limits. Check the profile and machine
shown in the dialog. The login stays on that machine. You can add an
account remotely when the target machine reports remote sign-in support for
that CLI; where it doesn't, the dialog says to sign in on that machine
itself. Where a CLI isn't installed on the machine you chose, **Install**
beside it installs it there, if Agent Interface Core on that machine can. It
runs the CLI's own official installer as the user Core runs as, so the CLI is there
for every profile on that machine, and the installer may add a line to that
user's shell startup file. You can close the dialog meanwhile. Once the CLI is
there, choose **Continue in browser** to sign in. If it couldn't be installed,
the dialog says why, shows the last lines the installer wrote and offers **Try
again**. The dialog follows whatever step Core asks for on that machine:
either entering a device code on the provider's page, or pasting the code or
callback address the provider's page gives back and choosing **Send code**
(if it isn't accepted, the code stays in the field to correct). Remote
sign-in never reads the clipboard automatically. To renew an existing
account, open Usage and choose its machine. If the CLI reports renewal
support there, open the account's **⋯** menu and choose **Renew login** or,
if signed out, **Sign in again**;
you do not need to stop running agents first. You can renew remotely when
that machine supports remote sign-in for the CLI; otherwise sign in on that
machine itself. If renewal is unavailable (for example, when the machine
can't isolate the sign-in), follow the instructions on the account card.
Renewing the same provider login confirms the renewal. If you sign in with a
different provider account from Usage, that login is kept, the original
account is unchanged, and no agents move. If a renewal can't be verified,
the app says why, nothing is replaced and the earlier login stays saved; if an
account's identity isn't recorded, add the login as a new account instead.

For additional accounts added with **Add account**, **Who uses it?** keeps
the default as it is, makes the new account the default, or gives it only to
the agents you choose. For local sign-in,
if **Finish in your browser** shows a device code, the app copies it to the clipboard. Paste it on the
provider's page. Use **Copy** beside the code to copy it again.
When the page gives you a code
to bring back, type it, or copy it on the page and come back: the dialog
offers what you copied since it opened and sends it only once you choose
**Send code**. If the app loses the reply, it checks the sign-in before
offering the page again. An Antigravity account with more than one plan asks
for one after the code: choose it under **Choose a plan**, then **Continue**.
Closing the dialog asks Core to cancel a sign-in
under way. If Core can't confirm, choose **Cancel** again to leave the dialog.
Closing the window, or quitting the app, also cancels one this dialog started
that is still waiting for you. A renewal that was already under way when you opened the dialog, or
that the app found again after losing the reply that started it, keeps waiting:
choose **Cancel** in the dialog to cancel it.
If another sign-in to the same CLI is already under way, as after the app was
killed during one, choose **End it and start again**. Left alone, it ends when
it expires.
Once the sign-in expires, choose **Close** to dismiss it immediately.
A dot beside **Usage** in the status row means accounts on connected
machines need you, as Agent Interface Core counts them. Another account
with room does not hide it, and it clears once Core's count does, not when
you open Usage.

Usage lists each account in trouble above its tabs, on any machine of the
profile: one running low, one with nothing left, one signed out, or one
Core couldn't check, with the agents that use it. One on a machine that is
away is shown as last known. **Show account** opens the account on its
machine. **Dismiss** hides an alert until its trouble
ends; if the same trouble begins again, it is a new alert.

The agent roster refreshes immediately, and at once when Agent Interface Core reports
a changed state. It is also read again two seconds after each completed request,
or every 15 seconds while Agent Interface Core's push stream is connected or no
workspace window can be seen. Team and Access use this same list. An agent's
reviews, builds and tests show as Core announces them. A change in an agent's
role, lead or access prompts a fresh read when Core announces it, at least five
seconds after the last one. A change you make in Access is read at once.
If Core refuses the original profile binding, Team keeps the last rows
and asks you to reconnect to that profile.

The lists in Documents, Sheets, Responses, Decisions and Plans refresh as
soon as you return to them. While visible, they refresh when Core reports
a change and check again once a minute in case they missed one. Without
a live connection to Core's change stream, Plans checks every 20 seconds
and the other four lists every three seconds.
An open Document checks every three seconds for a newer revision and
reads the contents again only when you refresh it. A workbook loads when
you open or refresh it.

Activity refreshes ten seconds after each read, and Skills and Policies
after 30. Interactions refreshes every 20 seconds while shown. Usage reads
its accounts every 10 seconds while shown and at once when Agent Interface
Core reports a change. Reviews are read when shown and when Agent Interface
Core reports a change. An empty pane in a profile's workspace reads the
documents and sheets lists when it shows and every 15 seconds after, so it can
find them as you type. Access reads an agent's own record when you choose
it. If the list keeps refreshing while that record loads, settings such as
**Development Access** can still appear alongside the latest grant warnings.
If a grant changes status during that check, Access reads the settings again.
Access checks browsers, open site requests and pending access changes every
three seconds while shown, except while an agent's own record is still being
read. Hiding Access pauses its browser updates. Showing it again reconnects
and refreshes the list.
While a window is hidden, minimised or fully covered, its views stop reading.
When it shows, they read again at once, and an open Document checks for a newer
revision, rereading only if there is one or its last read failed. The Sheets
list refreshes at once. An open workbook keeps what it shows until you
refresh it. A Workspace pane
reads the documents list only while it shows, not under Sheets, and reads it
again at once when you return to it. It reopens on the section it last showed,
Documents, Sheets, Code or Videos, when you open the library again.
An agent's card rereads its overview and connections every three
seconds, its usage every 15 and its skills and policies every 30.
When you choose **Restart** on the card, the button disappears while the card
follows that restart. The message goes away on success or tells you why the
restart failed. Choosing **Refresh** or closing the message with its **x**
stops these updates without cancelling the restart. Until Agent Interface Core has
answered a start, stop or restart, **Refresh** leaves its message, so the card can
still say why it failed. One you close with its **x** stays closed.
The Background section lists the agent's runs, such as reviews and builds. Runs
that ended stay listed after the app restarts, while Agent Interface Core still
has them. Choose **View** to watch a run's output in a read-only pane beside
the card. You can select and copy text while the run is on another machine.
**Remove** on the card asks first, then stops the agent and takes it out of the
profile. The agent's private folder, with its conversations, stays on its
machines. Your project folder and files stay too; Agent Interface Core removes
only the skill links it added there.
If the connection drops, the pane tries to reconnect while the view is
available. Both machines need a version of Agent Interface Core that supports
remote run views. A view lasts about 30 minutes after the run's output ends.
Once the view expires, the pane stops reconnecting.
A queued or running run shows **Stop**; choose
**Stop run** to confirm, or **Keep** (or Escape) to leave it. A queued run is
withdrawn at once; a running one shows "stopping" until it ends. The row says
who asked, and says "stopped by" only once Agent Interface Core confirmed the stop: a
run that ended on its own first keeps its own result. A rotating
ring marks working or starting agents; labels distinguish starting, working,
blocked, needs you, idle and unknown. Failed requests show unavailable or stale
data, rather than treating the last successful state as current. When Agent
Interface Core does not answer in time, the sidebar says "not answering" and,
if it has read the agents before, how long ago. The notice wraps to fit the
panel.

If Agent Interface Core has stopped on this computer, choose **Start** under
**AGENTS**. With that group folded or hidden, look in **New pane** instead.
From the keyboard, focus the panel (Command-B on macOS, Ctrl-Shift-B on Linux),
then press Tab and Enter. If the workspace opens to **Workspace profile
unavailable**, **Start** is there and Enter starts it. The workspace stays
open and reconnects when the service returns. If starting fails, the notice
says why and offers **Try again**. During an update, wait for it to finish.

While a profile's home moves to another machine, the profile is closed for a time.
A line above the panes says where it moves, how much is left to copy and when the
copying ends at the latest; the profile is back some time after that. The panes
and views stay as they were last read, and nothing you change meanwhile is taken.
A workspace opened during the move says the same in place of its panes. You need
not do anything: both go on by themselves once the profile is back. If the home
moved where this computer can't follow by itself, the same place names the machine
that is the home now.

If you retry a share, chat message, its delivery, Sheet feedback or agent
replacement after a lost reply, a home move can block the retry. The message tells you the earlier
request may still have gone through.

When the tmux server that runs on this machine and
the installed tmux do not fit together, Agent Interface Core says so in a line over
the agents, until they do, and an agent's pane that cannot be opened says the same.
These are polled observations, so changes appear after the next successful response.

Another terminal says so itself when it runs on a tmux that no tmux on this computer
can open, as after an update of tmux. It goes on running. If it says which tmux to
install, that one opens it. Or restart the computer: the pane then opens with a new
shell in its saved folder, and what ran in it has ended.

## Organize workspaces and tabs

Open the workspace menu by clicking the workspace block, which drops it below
the block, or by right-clicking it, which opens it where you clicked. Opening
Settings closes any menu, Jump or New workspace popover that is open.
Choose **New workspace**, or press Command-Shift-N, and enter a name. Enter
saves it; Escape cancels. New workspaces have no tabs or shells.
If Agent Interface Core isn't running on this computer, as after **Continue with
terminals**, a new workspace still runs terminals, and **Set up Agent Interface
Core** there starts it. If this computer has a profile, you are back in **New
workspace** with the name you typed; if it has none, setup asks for one.
Choose **Delete** to remove an empty workspace; the last workspace and
workspaces with tabs cannot be deleted. Deleting selects the first remaining
workspace and leaves its tabs and sessions intact.

A workspace without a profile has **Choose profile…** in its menu. One whose
profile cannot be reached has **Change profile…**, in its menu and on its
**Workspace profile unavailable** screen. Pick a ready profile; the workspace
keeps its tabs and panes, and panes attached to that profile's agents show
them. In a workspace that had no profile, a pane follows the profile when its
session is on the profile's tmux server, whether or not it is an agent's. A
pane whose session is on another tmux server keeps that server, which the
profile's panes do not connect to, even when the session has the name of one
of the profile's agents. Such a pane says its session belongs to a different
profile socket; choose **Detach** to return it to its chooser. The session
keeps running in tmux. Ordinary shells become
shells of the profile; the shells they showed keep running, and the app says
how to list them when their panes close.

Click **+** under the pinned tabs or press Command-T for a new tab.
Command-D splits right; Command-Shift-D splits below. Each opens the finder in a
tab or pane that is not made yet: the panel ends with a dashed **New tab ·
choosing** row, or a dashed pane stands beside the one you were in. Choosing
makes the tab or pane and opens your choice in it. Escape with nothing typed,
Close pane, or going to another tab or pane drops it and leaves your tabs as they were.
A workspace without tabs shows its first tab's finder straight away: press
Enter for a terminal.
Drag a tab in the sidebar above or below another tab, or a workspace in the
switcher before or after another, to move it there: a line shows where it will
land, and Escape lets go with nothing moved. The order is saved, and the
selection stays where it was.
The finder, in a new tab or pane and in any empty pane, is the pane itself,
headed **New tab** or **New pane** with a dashed edge: a prompt at its top
left over one listing. Enter alone opens a terminal, the
first row, which shows the folder it starts in and that folder's branch.
Type to search everything the pane can open at once: an agent, a
connection, a tmux session, a document or a sheet, each kind under its own heading, the kind with
the best match first and at most five matches of a kind — five top-level
agents, with their matching nested rows, for **AGENTS** (the heading says so,
as `5 of 12`; sessions are all listed). An offline agent is found by its name
too, once you type: up to five of them come after up to five that run.
An offline agent with a review, browser or swarm under it counts among those
that run, even when only the agent's name matches. Choose an offline agent
to get its pane, which offers **Resume** and **Start new**. Up and Down move through the rows and
come round at either end, Enter opens the chosen row, and Command-Enter
(Control-Enter on Linux) opens a terminal whatever is chosen. Escape empties
the prompt; with nothing typed it drops a new tab or pane. Nothing is created
until you choose. New tabs
use the launch directory, or your home folder when the app was opened from the
Dock or Finder; splits inherit the ordinary shell’s remembered directory.
The new arrangement appears after saving. Navigation made while saving stays local;
otherwise the new tab or pane is selected.

Drag the divider between native panes to adjust their relative sizes. Release
saves the ratio; Escape or switching to another window during a drag cancels it.
This declares the native viewport's size to tmux. Its `window-size` policy
can change the shared window geometry seen by other clients. A changed tab or
split tree cancels the gesture. Save errors offer **Retry saving** or **Discard**.

To rearrange panes within a tab, drag a pane by its header. The pane comes
with the pointer, and the other panes rearrange as you move to show where it
would land: beside the nearest edge of the pane under the pointer, marked by
a highlight. Release to move it into an equal split there; its session or
view stays intact. Drop outside the panes, or press Escape, to cancel.

To move a pane to another tab of the workspace, carry it over that tab in the
sidebar. The tab opens with the pane at its right, and you place it there in
the same way; a release anywhere leaves it in that tab, and Escape takes it
back. The last pane of a tab stays in it. Restore an
expanded pane before rearranging it. Terminal headers must be set to Always
or On hover in Settings. Saving uses the same **Retry saving** and **Discard** controls.

## Open a shell or attach a session

Choose **terminal** in an empty pane (or **Open terminal** in tab options, in a workspace
without a profile) to start its
login shell, or reuse it if already running. The pane is saved before its shell
starts; a save error offers **Retry saving** or **Discard**. The new shell uses its saved directory
and the creating window's allowed environment. Existing shells retain their process
and environment. Navigating away before saving finishes cancels pending startup;
choose it again when returning. Exited shells retain their output and
are not restarted by this action.

In a zsh, bash or fish terminal of a workspace without a profile, typing
`claude`, `codex`, `opencode` or `agy` first asks
whether to start an Agent Interface Core agent instead, since a session started by hand has
no Agent Interface Core skills, policies or messaging. Press Enter (or Y) and give the
agent a name, by default the folder's, to start it with `agent-interface start`
in that folder; it starts in the background, without the arguments you typed,
and appears among the agents. Answer n to run the program as typed. Shells
started before this check existed are not asked. Agent sessions, scripts, pipes and computers without Agent Interface Core are
never asked, and a `claude`, `codex`, `opencode` or `agy` function of your own is kept.

Ordinary shells use the library's persistent tmux shell server; attachments use
their saved source socket, or the source resolved from the launch environment.
Moving the whole library folder on the same filesystem keeps its running ordinary
shells for a registered library. A copy can use its
own server. For a move between volumes,
close the app and identify the intended destination and the former absolute
folder path. With the standard Linux installation, run
`"$HOME/.local/lib/agent-interface/bin/agent-interface-desktop" --data-dir NEW_FOLDER --reconnect-shells-from FORMER_FOLDER`.
With the standard macOS installation, run
`"$HOME/Applications/Agent Interface.app/Contents/MacOS/agent-interface-desktop" --data-dir NEW_FOLDER --reconnect-shells-from FORMER_FOLDER`.
Reopen the destination library to reach its existing sessions. If you moved
the library to a different path and already started separate shells there,
exit them before recovering the original server.

If the original volume was remounted at the same location, **run recovery
before choosing Open terminal**. Open terminal starts fresh shells and
replaces the marker needed to reconnect at that path. Use the library's
physical folder path for both arguments. If you reach it through a symlink,
run `pwd -P` from inside the library folder to get that path. Same-path
recovery works on volumes that support hard links and report file creation
times.

If you copied the library to a replacement volume mounted at the old path,
the app cannot verify it as the original there. Move the copied library
folder to a different path and run the command above with the new and former
paths. To start fresh shells for the copy, choose **Open terminal**.

Pick a session in an empty pane (without a profile they are listed; with one,
type its name), or press Command-Shift-A, to
choose an existing source session. Type to filter names, use Up/Down and Enter,
or click a row. Escape or Cancel closes the chooser. It retains its destination
when focus moves within the tab; a changed or hidden empty destination must be
chosen again. Confirmation saves before replacing the terminal. Empty panes keep
their identity and saved directory when filled. Replacing an ordinary terminal
leaves its shell on the library server. Saves refresh the current tab’s nonempty
ordinary-shell directories, including parked shells, without copying external
session directories. Failed reads retain saved paths. In a workspace without a
profile, **Return to shell** in tab options restores the existing ordinary shell
after saving; choose **Open terminal** if that shell is absent. The chooser lists tmux sessions
without optional agent metadata. In a profile's workspace it leaves out run views,
which open from their agent's card, and the shells the profile opened for panes,
which belong to their panes.

If Agent Interface Core stops answering, **New pane** and **Attach session**
hide the profile’s session names. Leave the chooser open and the app will
try again automatically. If the profile or machine has changed, check the
profile in **Settings → Profiles**.

In a profile's workspace the empty pane lists **terminal** under **OPEN**,
**documents** and **sheets** under **VIEWS** (each with how many there are
and the latest title), then **AGENTS**, each with its state in words and the
direction it is on now. While the prompt is empty, the number keys 1 to 9
choose the numbered rows. **AGENTS** lists every agent that needs you or is
working, then three of the others: first one whose swarm member needs you or
works, or that runs a review, then those you went to last, from an empty pane
or the panel; typing a name finds the rest. Nothing else opens in a pane:
Decisions, Responses, Plans, Interactions, Reviews, Activity, Usage, Team, Access,
Skills and Policies open from the status row, and Settings from the panel. The app keeps the
last 64 agents you went to in `recent-agents.json` beside `settings.toml`; it
never leaves your machine. Each agent shows with
what it started folded under it: its reviews and other runs with a
view, its browser and its swarms,
whose members show by their short names. Right arrow opens the selected agent
or swarm; Left arrow closes it, or from a row under another goes up to that
row. Once the prompt holds text, the arrows move its caret instead, and the
list shows every matching row under its agent, so typing `coder` finds the
swarm members named so. Enter attaches the selected agent or member in the
pane, opens a browser's view, opens a swarm's members together as a tab, or
shows a run's read-only output when the service provides a view. A review
without a view cannot be chosen. Connections and the tmux sessions that
belong to no agent are answers to a search: type a connection's name to find
it, or type `connections` for **all connections** and matching connections (up
to five rows in all), each opening Connections in the pane. The number keys
choose top-level rows only.

Once their lists are read, **documents** and **sheets** show how many they
hold. The letters of a row's name that match what you typed are drawn in the
accent colour. Typing also finds documents and sheets, by title or by their author's name,
under **DOCUMENTS** and **SHEETS**; type `doc` or `sheets` for up to five
matches of that kind (title matches come first, newest first among equally
ranked matches; if more than five match, the heading shows the total). Choosing
one opens the Workspace view in the pane with that document or workbook open.
Press Tab on **documents** or **sheets** to search inside it: the prompt shows
the group as a chip, the list shows its newest 50, text filters them by title
or author, and the last row, **all documents** or **all sheets**, opens the
whole table. Escape clears typed text first; with an empty prompt, Escape or
Backspace goes back to everything.

Attached sessions reconnect automatically when the saved session returns on its
source server. A pane tries at once, then less often after each failure, until it
waits 30 seconds between tries while shown or two minutes while hidden; a try
never starts an agent or creates a session on its own. A pane showing an agent on
another machine retries in the same way after a dropped connection, after its
access ended, and while its agent restarts, and opens again once Agent Interface
Core lists its agent running. Meanwhile it keeps its last screen, and shows
**Reconnecting…** at its top right once that takes more than a moment. When the
agent's machine is out of reach, it says that there, and when the machine was last
seen. **No report from its machine yet** means that Agent Interface Core has
restarted and that machine has not reported the agent since, which can take a
minute or so. In both cases nobody knows
whether the agent runs, so the pane does not call it stopped.
The pane of an agent on this machine says **Not known yet whether it runs** while there
is no session and Agent Interface Core has not found out. It opens once the agent runs;
to start the agent, use its menu under **AGENTS**. While Agent Interface Core says there, over
the agents, that the tmux on this machine does not fit together, only an offline agent of
this machine can be started.
If Agent Interface Core fails five times in a row to
open the terminal, the pane shows the reason and goes on trying; **Open again** tries
at once. If it refuses the access, the pane shows the reason and waits for
**Open again**. On a machine that is not the profile's home, it does so whenever
its access ended, also in a new pane or window for the same agent, and no terminal
of another machine opens before the home answers. When Agent Interface Core moves an
agent to another machine, its open panes follow it there, and back, and show its
last screen until then. What you type while a pane has no session is not sent, and
the pane says so. After a dropped connection to an agent on another machine, the last
screen stays until the new one has arrived, and what you type once the pane is
connected again is sent then. If you typed before that, it takes nothing until the
new screen is there, so that no half of a line is sent. What has waited 15 seconds
for the new screen is not sent either, and the pane says so.
The lines above the screen stay as well, without what
went by meanwhile, and if you had scrolled up, you go on reading where you were.
If another agent has been registered under the name
since, the pane says that instead of trying, and **Open again** opens that agent.
It may first say only that its own agent is no longer registered under the name,
until the list of agents shows who has it now. If its own agent gets the name back,
the pane goes on by itself.
The same holds for a new pane: it opens the agent on another machine whose row you
chose, or says that this one no longer has the name.
When the pane shows a stopped Agent Interface Core agent, a card over its last
output says how long ago it stopped. A warning about input that was not sent
stays above the card if **Resume** fails. Click the terminal to dismiss it.
In a short pane, scroll the card to reach its buttons.
**Resume** asks Agent Interface Core to continue its saved conversation with the
agent's saved runtime and model. **Start new** starts a new conversation in the
agent's own CLI; when its machine can start it in others too, it opens a menu of
them, its own first, and choosing another starts the new conversation in that
CLI, which Agent Interface Core then keeps as the agent's runtime. The card says
**Resuming** or **Starting in** the CLI until the agent's session appears and
the pane connects. When that takes longer, as on a bad connection, the card counts
the seconds and says while the agent's machine has not answered. When Agent
Interface Core refuses, or finds while it waits for the CLI that it exited, the card
says so with the reason, and **Start new** becomes the main button. When an agent on another
machine starts but its pane cannot open, the card says why and offers **Open
again**; an agent that stops again before it is listed running gets its
buttons back. You can select and copy these reasons, and the error under any
other pane whose session could not be shown. While Agent Interface Core restarts an
agent that asked for a fresh session, its live terminal is marked **Restart
pending**; once the old session ends, the pane says the agent is restarting,
offers neither Resume nor Start new, and attaches the new session by itself. A
restart that fails shows Agent Interface Core's reason. This holds for an agent on another
machine too. **Detach** returns the pane
to its chooser. An ordinary terminal whose saved shell is no longer running, such
as after a restart, starts a new shell in its saved directory once, automatically.
If that fails, **Open terminal** tries again. Starting a new shell does not
restore a lost shell's process state.
Command-Shift-X
(Ctrl+Shift+X on Linux; with no shortcut set, **Detach** in tab options) works with attached sessions, ordinary terminals and
native views such as an agent's card and Workspace. Detaching keeps the pane and its saved
directory, so you can choose new content or reopen the existing terminal. The
change takes effect after saving; it sends no session-termination command.

Switching tabs, workspaces or pane focus keeps existing connections alive.
A connection ends when its session disconnects, you detach or replace its pane,
remove its tab, open another library, or close its native window. The source’s
session-lifetime policy still applies to an explicit detach. Connections preserve
the session environment. A displayed
terminal sizes its session to the pane under tmux's `window-size` option; text
scales to fit when the shared grid is larger. With one session open in two places,
as on two computers, it has the size of the pane used last: click in the other one,
type in it or bring its window to the front, and the session takes that pane's size. The last output of an ended session
stays readable in a smaller pane: it scales down a little, then its lines are cut
at the pane's edge until the pane is wider again. An agent tile reflows at its own width like any other. Hiding or closing an agent tile releases its size and lets tmux use other attached clients or the session’s default dimensions, at least 80 columns, so its prompt stays usable in the background.

### What a clean session starts with

**Start new** opens a fresh CLI conversation. **Resume** asks the CLI to
continue the saved one. By default, Core supplies a fresh session with the
agent's current brief, including applicable policies and any saved swarm
handoff. Core leaves earlier conversations out of the brief. Core passes the
brief via a system-prompt file in Claude Code, a startup hook in Codex and
Antigravity CLI, and an instructions file in OpenCode (working-session
verification of the Codex and OpenCode paths is still pending).

The agent can still read workspace files, including notes left there.
Core links shared skills for all four CLIs. Claude Code, Codex and OpenCode
load the project's `AGENTS.md` at startup. Whether Antigravity CLI loads
that file or discovers the linked skills on its own is unverified.

Core keeps a separate working home for each combination of agent, CLI
account and execution mode, even when two agents share a login.
In a sandbox, the agent can read its own session files. Another agent's
private home is outside that sandbox. An [unsandboxed agent](#access-and-named-browsers)
has your account's access to files on that machine. For all four CLIs below,
whether the CLI's own session list shows another agent's sessions is unverified.

Through Core, an agent can use `agent-interface output NAME` to read another
agent's recorded replies in the profile. The transcript omits tool calls,
results and thinking.
Seeing the screen requires permission to watch that agent's terminal.

The CLI's own memory is separate from workspace notes, policies and skills.
To turn it on through a configuration file, edit the copy in the agent's
working home on the machine where it runs. After changing a file or the
agent's environment, start or resume the agent.

| CLI | Session records and memory |
|---|---|
| Codex 0.177.1 | Conversations stay in the agent's Codex home. Memories are off by default. Set `memories = true` under `[features]` in the agent's `$CODEX_HOME/config.toml`. |
| Claude Code 2.1.353 | Project conversations are under the agent's `CLAUDE_CONFIG_DIR`. Core turns auto memory off by default. Set `CLAUDE_CODE_DISABLE_AUTO_MEMORY` to `"0"` in the agent's `env` (keep its other variables) or in the `env` object in its `settings.json`. |
| OpenCode 2.5.1 | Each agent has its own database. Home memory defaults to off in release builds and on in local and development builds. Merge `{"experimental":{"home_memory":true}}` into the active `opencode.json`. Memory maintenance can then read recent conversations across projects in the same data home. |
| Antigravity CLI 1.6.1 | Transcripts are in the agent's own home. Core sets no memory override. No memory switch is documented, and what the CLI recalls across sessions is unverified. |

### After a missed handoff

If an agent stopped before leaving notes, choose **Resume** to continue
its saved session when available. If you've started a fresh session, ask
the agent to run `agent-interface output --previous`. Anyone allowed to watch
the agent's terminal can read the record, including the profile owner, the
agent itself, agents that manage it and its swarm teammates. As owner, run
`agent-interface output --previous NAME` to read it yourself.

Core reads only the immediately preceding session for the same profile
and agent registration, or the last session if the agent is stopped.
Resuming or using `/clear` alone keeps the current session and leaves
the previous one unchanged.

For all four CLIs, Core reads the record from the machine that holds it.
A plain `output` transcript shows replies. With `--previous`, Core shows
prompts, short summaries of tool calls and their outcomes, and replies.
It omits thinking, raw tool arguments and raw tool output. It never falls
back to the terminal screen. If it can't read the record, it explains why.

- `previous_session_none` means Core recorded no earlier session for this
  agent registration.
- `previous_session_machine_offline` means the machine holding the record
  is offline. Try again when it reconnects.
- `previous_session_pruned` means the record is missing, was pruned, was
  never written or can't be read.

## Agents on other machines

A profile can run agents on more than one machine. In the sidebar's **AGENTS**
section, every agent is in one list, and an agent on another machine carries a
tag with that machine's name. When that machine is offline or no longer in the
profile, the tag says so, and pointing at it shows when the machine was last
seen. An offline agent on another machine is listed, like one on this
machine, only while its reviews or swarms go on; it is dimmed and listed last
unless something under it needs you or works. Right-click an agent,
or use its **⋯** button, for **Open remote terminal**, **Restart (new session)**,
**Restart (resume)** and **Stop**, which **Stop agent** then confirms, or
**Resume** and **Start new** when it is offline. While the window waits for
Core to answer a start, stop or restart, no other of these can be chosen in
that agent's menu, even if the window reconnects to the profile, with one
exception: once an agent that is still starting is listed as running, it can be
stopped, and Core does that as soon as the start has ended. Its terminal can be
opened meanwhile.

The status row shows a restart in progress and explains any failure. If you
start, stop or restart that agent again, the status row waits for Core's reply
before showing an earlier restart failure. Once Core accepts a new restart,
only its result counts for that agent.

When the agent's machine is out of reach or hasn't reported the agent since
Agent Interface Core restarted, the list shows a question mark and the menu
says the agent's state is unknown. It offers
**Resume** and **Start new** then, last and in grey, only while Core itself lists the
agent as unknown and its machine is connected. This holds for an agent on this machine
too. The Team view can group agents by **Machine**, and Jump shows each agent's
state and machine, or why its state is not known.

An offline machine can still have a running agent. If the agent's menu
offers **Stop**, once you confirm it the app shows **Stopping** with the
agent's name while it waits for Core's reply. If Core can't reach the machine
to check the session, it can't send the stop. If the connection fails after it
sends the stop, the agent may already have stopped. The app shows the reason
for a refusal or asks you to check the agent's status. Wait for the machine to
reconnect and check before trying again.

To start elsewhere without waiting, see **Settings → Profiles → Machines →
[Replace agent machine](#leaving-disconnecting-continuing-offline-and-replacing-a-machine)**.
This moves the whole workspace and tries to start just the main agent,
without the old machine's CLI history. The old session may still be running.

A remote agent's pane is drawn natively like any other terminal. It shows
**Remote terminal · Watch only** or **Remote terminal · Can type**, depending on
what the profile allows, and only **Remote terminal** while it has no session.
In a watch-only pane, dragging selects text and the
wheel scrolls its history, even when the agent's program uses the mouse. While it
first connects the pane shows **Connecting…**. When it cannot open, it shows the
reason with **Open again** and **Detach**.

### Join a profile from this machine

To add this machine to a profile another machine is home to, get a join code
first: on a machine of the profile, open **Settings → Profiles**, choose the
profile, then **Get a join code** under **Machines**, and copy the code. It works
once, for 15 minutes, from any network. Then, on this machine, choose
**Settings → Profiles → Join a profile**, paste the code and choose **Join**. The
code approves the join, so there is nothing to compare or approve.

Each machine keeps a profile's work in a folder of its own, and the profile's
agents work inside it. The page suggests one in `agent-interface` in your home
folder, named after the profile; type another or pick one with **Choose…**. Core
creates the folder if it isn't there. If the folder can't be used or made, this
machine does not join: choose another folder and try again with **Join with this
folder**; your join code is kept.

Once this machine has joined, **Open** with the profile's name shows the profile's
workspace, and makes one if there is none yet: choose there which of its agents, or
which terminal or view, to open first.

Agents start in a sandbox on this machine too. If it can't make one yet, the page
says so under **Open**, with what is missing and one command that adds it. Choose
**Copy**, run it in a terminal, then choose **Check again**; Agent Interface never
runs it for you. If the page then offers **Restart the service**, choose it. You can
choose **Open** before any of that is done; only while the service restarts does it
wait.

While Agent Interface Core can't take the join on yet, the page says that this
machine hasn't joined yet, with the reason, and the app keeps trying. If it is older
than this app needs, the page says so before it sends the join: update it as it says,
then choose **Try again**, which keeps your join code and folder.
If Core says to start its service yourself, follow its instructions and choose
**Start again**. The code and folder are still there. Paste a new code over
the selected one if it has expired, then choose **Join**.

The page follows the join and says how it ended: joined, already joined before,
not approved, lapsed, cancelled, or why it couldn't join. **Cancel**, or leaving
the page with **Back**, gives a join in progress up, as closing Settings with its close
button or closing the window does. Esc or a click outside Settings leaves a
join in progress alone. Adding a machine needs Pro on the
profile's home: when the home has none, the page lists the steps to take there
and offers **Check again**, keeping a join code you used. A machine that serves
a profile already needs Pro to join another, and the page shows the Pro card.
If you sign in with Pro or a trial, the join goes on by itself. On Free, the
invitation comes back and the page keeps your join code and folder. If you
get Pro later, choose **Join**.

If that one profile was never used, as one an earlier first run made,
the page offers to remove it and join instead, so
that no Pro is needed. It asks once more before anything goes, then says where
the profile's folder lies now. Agent tools signed in to in that profile have to be
signed in to again in the next one; those in your own terminal are not affected. The workspace that was on it keeps its tabs, and
the joined profile opens in it. If only a terminal is open in the profile, the page
says so: close it, then choose **Look again**. The same button is there while Agent
Interface Core is busy with the profile. If Agent Interface Core finds the profile in use
after all, the page says why and nothing changes. When Agent Interface Core refuses the
folder, as one that overlaps another profile's, the page shows its reason:
choose another and then **Join with this folder**. To join with a code from the command line, run
`agent-interface profile join CODE --root DIR`. When a profile lacks a folder on
one of its machines, the page names the profile and the machine; set one there
under **Folder for this profile's work**, then choose **Check again**. Opening a profile for joining,
or getting a join code, names the machines of the profile that still lack one.
A join code you used is kept.

### Approve a machine that asks to join

While a machine asks to join a workspace's profile, the workspace's slot in
the sidebar is marked as needing you, and **Waiting on You** lists the request
above the decisions. Each request names the machine, the time it lapses, its
fingerprint (`SHA256:` and groups of four characters) and, when an agent
started the join, that agent. Check that the asking machine shows the same
fingerprint, then choose **Approve**, or **Deny** to refuse it. A request this
app may not answer says that only an approver with the Machines capability
can, and has no buttons. Every machine of the profile shows the request, and it
goes away on all of them once it is answered, lapses or the machine gives it
up. Waiting on You then says briefly how it ended, unless the app was out of
touch with Agent Interface Core at the time. Agent Interface Core lists join requests to
the owner and the profile's agents, and only the owner or an agent with the
Machines capability may answer them. If it refuses this app the list, Waiting
on You says so instead.

A server without a screen can ask to join over SSH instead: choose **Open for
joining** under **Machines**, which lasts 15 minutes, start the join on the server
and approve it here once the fingerprints match. A join code needs no approval.
The **Machines** section also lists
the profile's machines, which is home, whether each is online and each
machine's Agent Interface Core version when reported;
**Refresh** reads them again.

### Leaving, disconnecting, continuing offline and replacing a machine

Under **Machines**, every action names the machine being managed, and your files
on disk always stay where they are:

- **Leave** (shown on a member machine's own row only, never on home or for
  another machine): checks locally which agents on this machine will stop, how
  many local items are unsynced, whether home is reachable, open panes in
  this profile that will close, and how many unsent or unconfirmed
  drafts the profile has. If leaving also deletes a copy that a move of the
  profile's home left on this machine, it says so with the copy's size, and when
  it may be the only copy of the records; if that copy changed since, nothing has
  begun and it asks again.
  Leaving reports whether home acknowledged it, whether this machine left
  locally without telling home yet, whether agents only partly stopped (which
  keeps this machine in the profile until you run a fresh check), or whether
  the outcome is unknown. Unsent changes are never claimed to have reached home.
  Pending and kept leaves stay visible under **Settings → Profiles → Saved
  requests** (**Profile leaves**), even after the last profile is gone; checking
  an expired or evicted record reports that it is no longer known. Leaving the
  last profile on a machine frees its main-profile slot so you can start a fresh
  local profile on the free plan; your working files stay on disk without any
  home-only profile state.
- **Disconnect** (shown on home for each member row only): confirms with
  **Disconnect \<machine\> from this profile**, revokes trust and grants on
  home, cancels pending home launch requests for that machine, and reports
  whether remote stop was confirmed (offline machines cannot be confirmed
  stopped). If membership changes meanwhile, the list refreshes so you can
  confirm again. A copy that the machine still holds from a move of the
  profile's home is named with its size. It stays on that machine and can be
  deleted only once the machine has joined the profile again.
- **Move home here** (shown on home for each member row, once Agent Interface
  Core can move a home): first checks whether the profile's home can move to that
  machine, and shows everything the check found, how much is copied and about how
  long that takes. Nothing starts until you choose **Move home**. The profile
  stays open while most of it is copied, then closes for the rest, and Agent
  Interface Core restarts on every machine. If what the check found changes
  before the move starts, nothing starts and a new check is shown. If the answer
  is lost, **Send the start again** repeats the same request: it begins the move if
  it hasn't begun, and never a second one. **Dismiss** sends nothing and lets you
  start over; if the move did begin, the page shows it.
  While the home moves, **Machines** says on every machine how far it is and
  whether the profile is open. **Cancel the move** is there on the machine it
  began on for as long as Core can still cancel it, also while the profile is
  closed. How the move ended, and why if it failed, stays there for seven days or
  until you choose **Dismiss**.
- **Copies left by a move** (listed under the machine that holds them, with
  their size, on every machine): the old home keeps what it had when the home
  moved, and a move that failed can leave its finished copy. On home, **Delete**
  beside a copy asks first and says how much it frees; it can't be undone. If it
  isn't known whether a copy was deleted, the list is read again: a copy still
  there can be deleted again. A finished copy of a failed move may be the only
  copy of the profile's records, and the question says so. Under a machine that
  can't be asked, offline or not, nothing is listed.
- **Continue offline** (shown on a member machine only while disconnected from
  home and allowed by Core): lets you keep working locally without leaving the
  profile, and returns to connected automatically when home is reachable again.
  When an agent's superseded status is unknown, it is shown as unknown; kept
  local work paths are listed for reference.
- **Replace agent machine** (shown on home or a connected member): always runs
  a check first, showing the whole workspace that moves, every affected agent,
  and noting that only the main agent starts while the others move and stay
  stopped. If the previous machine cannot be confirmed stopped, you must
  explicitly acknowledge possible overlap before replacing. If the outcome is
  unknown, retry with the same request instead of running a new check.
- **Upgrade guide and rollout progress**: single member machines cannot be
  upgraded from home. Choose **Upgrade guide** on a member row to copy
  `agent-interface upgrade --machine` and
  `agent-interface upgrade --machine --status` to run on that machine. When a
  whole-profile rollout is active, **Machines** shows read-only progress per
  machine apart from its last reported Core version; if contact drops while
  home restarts, the page shows **Connection lost. Checking again** and keeps
  the last reported state without calling it failed.

**Settings** on a machine's row opens that machine's own settings, which the
other machines of the profile don't share:

- **Command folders**: folders of tools that its sandboxed agents may read and
  run. They don't change where a terminal looks for commands.
- **Found command folders**: the tool folders the machine found itself, each
  with the tools in it. They are added to what its sandboxed agents may read
  and run when an agent next starts. **Turn off** stops one being added and
  **Turn on** adds it again, each saved at once; a folder also listed under
  **Command folders** stays in use while it is off. One turned off that the
  machine no longer finds stays listed as **Not found now**; while the machine
  can't be asked, the list and each such folder say **Not checked**.
- **Writable folders**: folders outside their workspaces that its agents may
  write. A folder the machine doesn't take says why, such as **Refused: outside
  the profile's workspace root**; one it couldn't be asked about says **Not
  checked**, as while the machine is offline.
- **New terminals start in**: a folder, or **Automatic**, which is the folder
  the machine's agents share. It is used while the profile is Flexible: a
  Dedicated profile's terminals start in its workspace root. Where the
  folder is missing, or the machine has no agents or they share no folder in
  your home folder, a new terminal starts in your home folder.
- **Run OpenCode without a sandbox**: off unless you turn it on. It applies
  only on a Linux machine that can't sandbox agents: OpenCode then runs
  there without a sandbox, and other programs on that machine can reach its
  listener. Usage says, under OpenCode's accounts on that machine, whether
  it is on and whether Core verified that the listener is on loopback only.

**Add a folder** and **Change** open a field, and **Save** sends what it
holds; one field is open at a time, and what it holds stays until you save or
cancel it. **Remove** marks a folder as **To be removed**, and **Remove
marked** takes every marked folder off together, which is how to clear several
folders the machine refuses. Nothing else removes a marked folder: **Save**,
**Use automatic**, **Turn off** and **Turn on** each send only their own
change and leave the marks as they are. **Use automatic** saves at once.
Agent Interface Core checks a folder on the machine it belongs to and refuses
a whole change for one it can't use, in its own words. When it refuses both a
listed folder and the starting folder, mark the folder and choose **Remove
marked and use automatic**, which sends both in one change. If the settings were changed somewhere else meanwhile,
nothing is changed from here and they are shown as they are now, beside
anything you had typed. If they can't be read again either, they are put out
of sight and nothing can be sent, while what you typed and marked is kept:
**Read again** shows them once Agent Interface Core answers. Only the profile's owner changes them; anyone else
sees them shown only.

## Watch and use an agent's browser

An agent that drives a browser with
[agent-browser](https://github.com/vercel-labs/agent-browser) gets a
**Browser** row under it in the sidebar's **AGENTS** section, showing the
page's title or address. The row appears when the agent starts a session
named exactly as the agent, for example
`agent-browser --session <agent name> open https://example.com`, and goes
when the session closes. Only agents on this computer are matched, and only
sessions in agent-browser's usual folder: `AGENT_BROWSER_SOCKET_DIR`, else
`$XDG_RUNTIME_DIR/agent-browser`, else `~/.agent-browser`. Sessions in an
agent-browser namespace are not shown.

Click the row to open the **Browser** view, in a visible empty pane or a new
tab. An empty pane's chooser also lists each agent's browser under that
agent; choosing one opens the view in that pane. The view's header
names the agent and the page, by its title or else its site. Below it, the
page fills the pane as a live picture: all of it, as large as the pane holds
it, at the pane's top and centred across it. The agent's browser takes the
pane's size, the way a terminal does, so the agent works on the page exactly
as you see it: a tall pane gives it a tall page, and a narrow pane gives it
the site's narrow layout. Closing the view leaves the agent's browser at that
size. If the agent sets its own page size, it keeps it until you resize or
choose the pane again.

You can use the page in the view as in a browser while the agent keeps
working on it: click links and buttons, double click, drag to select text,
and scroll with the wheel or trackpad, also inside the page's own scrolling
areas. Only left clicks reach the page, and as plain clicks: right and
middle clicks, Ctrl-clicks and Cmd-clicks could open Chrome's own menu or a
new tab that the view doesn't show, so they are not sent to the page (a
Ctrl- or Cmd-click still selects the pane and gives the keyboard back to the
app, as any click on a pane does), and Shift and Option
are left off clicks, as a Shift-click opens a new window and an
Option-click downloads the link. Click in the page to type into it: a thin ring around the page shows
that your keys go there. Typing, Enter, Tab, Backspace, the arrows, Escape
and the page's own shortcuts reach the page, and so does text from accented
keys and input methods. Holding a key repeats it, as in a browser; type
accents with dead keys, such as Option-E then E, or an input method. In an
expanded pane, Escape first restores the layout. The app's shortcuts still work, as do Cmd-Q and
Settings. Copy, paste and cut are not passed to the page yet. To give the
keyboard back to the app, click the sidebar or another pane, or the view's
header, or use a shortcut that moves to another pane. The
pointer stays a plain arrow over the page. The agent's next snapshot shows
what you did.

**Open in Chrome** brings the agent's own Chrome window to the front, or, when the session runs
without a window (headless), opens the page's address in your Chrome. When
agent-browser attached to a browser it did not open, when a headless page
has no web address, when the agent's browser has no profile of its own (it
may be using your Chrome's), or on Linux, the button is disabled and says
why when you point at it. When the browser closes the view says **The browser ended.**;
if the page can't be reached the view says so and keeps trying. Only a
browser that agent-browser opened itself can be watched; one it attached to
can't be reached.

A Browser view is not kept when the app restarts: its pane reopens empty,
and the row opens it again.

### An agent's clean browser

Agent Interface Core can open a clean browser for an agent, with nothing of yours
in it. Such a browser always runs without a window and belongs to the agent.
While Agent Interface Core records it open and the agent runs on this computer,
the agent lists one row for each of the browser's open pages, named by the
page's title (or its site), and an empty pane's chooser shows that browser
instead of any agent-browser session. The rows follow the pages as the agent
opens and closes them. Clicking a row watches that page; the browser's own
row in the chooser watches the page the agent is using, or the page you
chose from a row while it is open, since every pane of one browser shows
the same page. The view's header
says since when the browser has been open. You can watch and use the page as
above, but the view doesn't resize it and has no **Open in Chrome**; when the
pane is smaller than the page, the whole page is scaled down to fit. A larger
pane doesn't enlarge a page that is already sharp on a Retina display; it
leaves space beside it.

A page you chose stays the page you watch: if it closes, the view says
**This page was closed.** rather than showing another page. A page behind the
one the agent is using doesn't show live, so its view shows a picture that
refreshes every second, the header marks it **View only**, and it takes no
input until it shows live again. If the header says **Refresh failed**,
the picture may be out of date. The app keeps trying and clears the warning
when a new picture arrives. The same warning shows over the last picture when
the browser stops sending any for another reason, and the page takes no input
until a new one comes; if none has come yet, the view says **The browser sends no
picture. Waiting for one…** When the browser closes the view says
**The agent's browser was closed.** and its rows go.

### An agent's preview browser

An agent can open a preview browser through Agent Interface Core, to look at
pages it serves itself. A sandboxed agent's has none of your sign-ins, reads
none of your files and opens no other website. An agent without a sandbox has a
browser of its own, without your sign-ins, which can open files and any website.
The agent's **Sandbox** row in Access says which mode it runs in.

While a preview browser is open and the agent runs on this computer, the agent
lists its pages as it does a clean browser's, and you watch and use them the
same way. A page without a title is named by its site and port, such as
`127.0.0.1:42010`; until the pages are known, or while there is none, the row
says **Preview browser**. An empty pane's chooser lists it too.

An agent can have a clean and a preview browser at once. The clean one's rows
come first, each opens in a view of its own, and closing one leaves the other
open.

### A signed-in browser an agent holds

While an agent on this computer holds one of your signed-in browsers (the
machine's default or a named one), the agent lists one row for each of the
browser's open pages, named by the page's title (or its site) and then the
browser's name, and an empty pane's chooser lists the browser under that
agent too. Until Agent Interface Core lists its pages, or while it has none,
there is one row with the browser's name. The rows follow the pages as the
agent opens and closes them; they appear when the hold starts and go when the
agent lets the browser go or you take it back, and a view still open then
says **The agent no longer holds this browser.**

Clicking a row opens the same Browser view on that page, and you can watch
and use the page as above; the view doesn't resize it and has no **Open in
Chrome**. A page you chose stays the page you watch, as with a clean browser.
The browser's row in the chooser, and **Watch** below, show the page the
agent is using, or the page you chose from a row while it is open.

An agent that holds a signed-in browser on another machine has one row for
it: the browser's name, then **on** and the machine's name. The row
opens nothing here; watch the browser in Agent Interface on that machine. It
goes when the hold ends, like the others.

With an Agent Interface Core that offers it, you can take over a browser an
agent holds on this computer, as for a check only a person can pass. Chrome
then starts again with a window for you, and once more without one when the
agent goes on. Each time open pages close, anything typed in them is lost, and
some sites may sign you out; the app says so before the button that does it.

- **When the agent asks**, its row and the workspace are marked as needing you,
  the **AGENTS** heading counts it, the open view says so under its header with
  the agent's reason, and [Waiting on You](#waiting-on-you) lists it. Press
  **Open window** in either place. The agent is listed with those that need
  you, also while it is offline; its row ends with the same mark, folded too,
  and the narrow rail marks it and says which browser it asks for.
- **Without being asked**, press **Take over** in the view's header, then
  **Open window**, or **Not now** to leave it.
- **While you have the window**, the agent's row says **with you** and the view
  rests. When you are finished, press **Done** in the view or in Waiting on
  You, or close that Chrome. The app may take half a minute to notice that you
  closed it.
- **After that** the view says **Waiting for the agent to go on…** and goes
  live by itself, on the agent's page, once the agent uses the browser again.
  If the agent lets the browser go instead, the view says so as above.

If the window can't be opened or closed, the app shows Agent Interface Core's
reason and you can press again. A browser on another machine is taken over in
Agent Interface there; here you see that its agent asks.

**Access**, **Browsers** offers the same view: a browser an agent is using on
this computer has **Watch** on its card, whether or not the card is open. The
app asks Agent Interface Core where to watch at the moment you press it. If
the browser has nothing to show yet, the card says **Nothing to watch yet**
beside **Watch**; press it again a little later. While you have the browser's
window, it says **You have its window**: give it back with **Done** in its view
or in Waiting on You, as **Take it back** here ends the agent's hold instead. A
browser an agent holds on another machine says **Watch it on its own machine**
instead: it can be watched only in the app running there.

## Connections

**Connections** shows a profile's links with other Agent Interface Core profiles. Open
it from the sidebar's **CONNECTIONS** section, from Jump, or in an empty pane
by typing `connections` and choosing **all connections**; a workspace has one Connections pane. The
section lists connections and requests by name with what waits on you.
When a profile is connected, earlier ended requests and connections for
the same ID stay in the pane under **Ended**. Pending requests and reviews
remain in the sidebar.
Clicking one opens it in the workspace's Connections pane; with none open,
Connections takes an empty pane in the current tab, else opens beside the
pane you are in, and Option-click opens it in a new tab instead.

Unnamed sidebar rows show a link icon and the first and last four characters
of the ID. Double-click a connected profile or a pending request you sent
to rename it right in the sidebar. You can also right-click the row or click
**⋯** and choose **Rename…**. Press Enter to save or Escape to cancel.
If saving fails, the field keeps your text and shows the reason. Choose
**Try again** to retry the save. If the name changed elsewhere, press
Escape and reopen **Rename…** to edit the current name instead.
The same menu lets you copy the full connection ID. For a connected profile,
**Disconnect…** opens a confirmation in the pane.

The pane opens on a list of every connection and request, grouped as **Needs
you** (a request to answer, or messages waiting for your review), **Connected**,
**Waiting for them** and **Ended**; a group with nothing in it is left out.
Each row says where it stands and when, such as **Request sent today 01:26 ·
expires in 6 days**, **Connected · last message 10:15** or **They disconnected ·
3 December**, or how many messages wait for review. A request that hasn't
reached the other profile yet says **Sending request** or **Not delivered yet**;
its page says why and when Agent Interface Core tries again. A row shows the name
you gave that profile, else the name it gives itself, else **Unnamed profile**
with the start and end of its connection ID. From five rows on, **All** and
**Needs you** narrow the list and **Filter connections** searches names and
connection IDs. Up and Down move through the rows and Enter opens one; a row's
**More** menu copies its connection ID and offers **Rename…**, **Open request**,
**Decline**, **Withdraw request…**, **Disconnect…**, **Connect again…** or
**Remove from list…** as its state allows. **Copy my ID** copies this profile's
connection ID to send to someone.

**Rename…** turns the name into a field where it is: Enter saves, Escape
cancels, and an empty field shows the profile's own name again. Only you see
this name. The other profile keeps its own. If you rename the same profile
in another window, the Connections pane shows the latest name when it
refreshes, even if you switched tabs while saving.

**Connect a profile** opens a popover to paste another profile's ID. It is
checked as you type, an optional name gives the profile a name in your list,
and **Send request** sends it; the popover then closes and
the new request waits under **Waiting for them**. A profile you already asked,
are connected with, or that already asked you is shown with **Show request**,
**Open** and its name, or **Review their request** in place of asking again. A request that
wasn't sent says why and keeps what you entered, with **Try again**.

An opened row is a page: its bar leads back to **Connections** (or Escape)
and says where it sits in its group, and `[` and `]` step to the previous and
next row. A request you sent shows its steps, when it was sent and when it
expires, with **Withdraw request**, which asks first: once withdrawn, they can
no longer accept it. One sent to you shows the profile's connection ID to
check, an optional name for your list, and **Accept** and **Decline**.
A connection shows its thread and a review gate for each direction, set to
**Review** or **Auto**; **Disconnect…** in its **More** menu asks first, and
**Stay connected** keeps it. A message longer than four lines shows its first
four with **Show more**.

A connection that ended by itself, because it went unused too long or its
relay changed, says **This connection is no longer active**, and the list
puts it under **Ended**. Nothing reconnects by itself. **Connect again…** opens
**Connect a profile** with that profile's ID filled in, for you to send.
Messages that never reached the relay say **Not sent**, and those that may
have reached it **Delivery outcome unknown**.

A request that was declined, expired, replaced, refused, withdrawn, or that otherwise ended, and a connection once it
shows **Disconnected** or **Ended**, can be taken off the list with **Remove
from list…**, which asks first. A connection goes with its messages and history; Documents and Sheets you kept
from it stay. Nothing changes for the other profile.

A connection's thread also shows the Documents and Sheets shared over it, by
when each was shared: who shared it, its title, its size and where it is, such
as **Sending**, **Alice kept it** or why it failed. One the other profile shares
with you waits for your review, counted with the messages that wait. While the
connection is up, **Keep** keeps it under that connection, where nothing in it
runs or reaches an agent, and **Decline** asks once, then refuses it and tells
them. A share you kept or
that ended can be deleted from this computer with **Delete**, also after the
connection stops. A share you sent can't be taken back.

A share you kept stays under its connection until you make it your own:
**Keep as document** makes it one of your Documents at once, and **Keep as
sheet…** asks which of your agents owns the new Sheet (Escape or **Cancel**
closes the list). The card then says it is one of your Documents or Sheets,
and **Open document** or **Open sheet** opens it in a Workspace pane beside
Connections. That Document's or Sheet's bar says **From** and the name the connection
had when you kept it, or **From a connected profile** when it had none. A
kept Document runs none of its own scripts, and its Git diffs and code excerpts
are not looked up in your checkouts. If
Agent Interface Core can't keep it, the pane says why: it has no room for another
Document or Sheet, the agent you chose is no longer registered, or it is
calculating another Sheet at that moment; choose the keep again once that
has passed.

To share a Document or Sheet, open it, choose **Share** in its bar, then
**Share** beside the connected profile to send it to. The revision you are
reading is the one sent, at most 2 MiB. The menu stays open: under the
profile's name it then says the share waits for their review, or why it
wasn't, in Agent Interface Core's words: too large, its title can't be
shared, the connection stopped, or four shares already wait to leave. If
Agent Interface Core stops answering mid-way, it says it isn't known whether
the share went, with **Retry**, which sends the same request again and never
makes a second share. Each profile keeps how its last share of that revision
went, and one that is no longer connected keeps its row without **Share**.
The menu lists the connected profiles where the profile
has Connections; with no profile connected it says so. Without Pro it offers
**Share with a profile**, which opens the Pro card beside it, and once you
are signed in, **Connect a profile** if none is connected yet. Below them,
the same menu saves what you are reading as a file: **Save as a file** for a
Document once it has been read, **Save as** XLSX, CSV, TSV or JSON for a
Sheet. In a pane narrower
than 900 points **Share** is its icon alone. Escape closes the menu.

When Connections can't be read, the pane
says why, with **Retry** and **Preview with sample data**, which shows example
records that change nothing until **Exit preview**. While Agent Interface Core isn't
sending updates, the pane says so at its foot and sending waits until it
answers.

## Access and named browsers

**Access** shows what each agent in a profile may reach and who it answers
to. Open it from **Access** in the status row or from Jump (type `access` or
`browsers`); it opens as a quick view. Tabs in its header switch
between **Agents**, **Browsers** and **GitHub**. If the tabs don't fit on
one line, they wrap below the title.

The agent list, under a find field, shows one line per agent, grouped
under **ORCHESTRATOR**, **COORDINATORS**, **MAIN AGENTS** and
**REVIEWERS** (configured agents without a role or with an unrecognized one
appear under **MAIN AGENTS**). A swarm's agents are neither listed nor offered
in a menu here, as they are gone when its work is done; a browser one of them
was given can still be taken away under **Browsers**. A shield marks an agent
that runs unsandboxed now or from its next start; hover it to see which. Under
**MAIN AGENTS**, agents that are running come first, so none of them is folded away under **N
more**. When no name matches what you type, the list says
**Nothing by that name.** A filter that leaves out the
open agent opens the first agent the list shows, or none; a filter chosen
during a bulk edit does so when you click **Done**. An open agent is never
folded away under **N more**. When the quick view is
narrow, the list and the chosen agent take turns: choose one to open it, and
**Agents** or Escape returns to the list. Choose an agent to see its access
on cards, one row per kind. **AUTHORITY** holds **Role**, **Manages** and
**Sandbox**; **CAN REACH** holds **GitHub**, **Folders**, **Browsers**,
**Docker and SSH**, **Approved commands**, **Development Access** and **CLI
extras** (each shown when Agent Interface Core offers it), and **Other** (only
when it holds grants this version can't change). **ITS NEW SWARMS** holds
**Swarm access**, when Agent Interface Core offers it, and is called **ITS
SWARMS** when the setting counts for running swarms too. Each row says what it
holds, with a note beside it: **Folders** names the first folder with its level
and how many more there are, a folder whose grant doesn't hold yet first,
**Browsers** the first browser with its sites. A note is
muted unless it needs attention, such as a grant not yet enforced, a change
waiting for a restart or a state that isn't known. Click a row to open its
controls in place, closing the one open before. The agent's name heads the detail with its machine on the right
(**This Mac** for this one); while saved changes wait for a restart,
**Restart to apply** there opens the same confirmation as **Restart now**.
If you widen the sidebar in a small window, the agent's name, machine and
restart button can move to separate lines. Hover over a shortened name to
read it in full. Each row shows its value and note below the label.
Role and **Answers to**
are offered for change only while the agents read is fresh, and **Answers to**
requires a role first. If you close Access just after saving a change and
open it again, the list waits for a fresh read before showing those choices.
Machine badges
throughout Access use the machine name or ID reported by Agent Interface Core rather
than assuming the local host.

**Role** changes its role (including **Reviewer**) and place. Choosing a role
first shows what an agent of that role manages and the capabilities it starts
with; **Make it ROLE** confirms it.

The **Sandbox** row and the **CAN REACH** card show the agent's own access.

- **Sandbox**: **Sandboxed** runs it with OS confinement: it reaches its own
  folders, its grants, the tools that **Development Access** opens, and the
  folders that its machine opens to all its agents, which are set under Machines
  and not listed here. **Unsandboxed** runs it without OS confinement.
  Choosing the other mode first checks what switching does: it lists why it can't switch, or says
  when switching starts a fresh CLI session or turns **Skip prompts** off,
  with Agent Interface Core's warning, before **Switch to MODE** confirms it.
  A switch takes effect when the agent next starts: while a session started
  in the other mode still runs, the setting is labelled **Next start** and the
  row says which mode it runs in and which it starts in next, or that the
  running mode is not known.
  **Skip prompts**, offered only unsandboxed (and enforced as owner-only by
  Agent Interface Core), lets its CLI run commands
  without asking for permission; a warning below it says that, with it on,
  neither OS confinement nor permission prompts protect the machine it runs on.
- **GitHub**: who it acts as, and its repositories at **Read**, **Read +
  issues** or **Write**. **Read + issues** is chosen first when adding one,
  as recommended for collaboration, and a granted repository moves to
  another level in one click. When the agent reaches more on it through its
  role, as its own repository or through profile-wide reach, the row says so
  beside the grant's level.
- Under **Folders**, a folder is granted
  **Read**, **Write**, or **External, read-only** (root-owner-only) for one
  outside the profile's Dedicated Workspace Root; no agent has authority
  outside a Dedicated Workspace Root. A grant of a single file is listed with
  the folders, marked **File, read-only** or **External file, read-only**: a
  file is only ever read, so it has no level to change, and is revoked the same
  way. **Add a folder** grants folders only.
- **Docker and SSH** has the Docker switch and lists each
  [SSH sign-in](#give-an-agent-ssh-access) separately. Its row says **SSH
  not read yet** until the agent's SSH sign-ins are known.
- **Approved commands** lists the commands you let this agent run outside its
  sandbox. Each grant shows the tool, resolved path, folder, machine and
  status. An **Active** grant takes effect immediately. If you see
  **Executable changed**, the agent needs to ask again. You can revoke the old
  grant by switching it off. You can grant command access only by
  [answering a request](#answer-a-command-request). Bulk edits leave these
  grants alone.
- **Development Access** lets a sandboxed agent read and run installed
  developer tools. It starts off for each agent. Open the row to see which
  folders Core would make available on that agent's machine at its next start.
  The profile owner can turn it on, and so can a top-level orchestrator that may
  grant folders, for an agent below it. It never approves commands outside the
  sandbox, and approving a command leaves this switch alone.

  Tool folders are read-only. The agent keeps its existing write access,
  including its workspace, private home and temporary folder. Only folders
  Core lists as extra writable folders add write access. Usually there are
  none. The switch grants no access to your personal files, credentials or
  other agents' folders outside the listed paths. Tools that need credentials
  from your home folder or write to their installation folder may fail.

  The switch shows the saved choice. Check the running session beside it
  and any limits Core reports. If the machine or mode can't support the
  setting, you can still turn a saved choice off. If Core cannot report the
  choice, reopen the row to check again.
- **CLI extras** are things an agent's CLI brings along by itself: **Hosted
  connectors**, **Account-synced skills**, **Built-in skills** and **Plugin
  tools**. See [Allow or limit CLI extras](#allow-or-limit-cli-extras).
- **Swarm access** sets what the swarms this agent starts begin with. See
  [Give an agent's swarms tools and folders](#give-an-agents-swarms-tools-and-folders).

Under **Approved commands**, **Recent runs** shows the newest runs first.
Choose **Show older** to read further back. An exit code of zero means success.
A nonzero code means failure. **Status unknown** leaves the outcome open.
Use **Stop** on a running command to end that run. Switching off its grant also
prevents future use and stops commands running under it. Both actions target
the command's process group. A child that left the group may continue running.
If the machine is offline, a stop may remain pending. When only command
grants are being revoked, **Stopping a revoked command** appears above the
agent's rows. The agent keeps running. Core blocks restarts until the command
has stopped and the revocation clears.

When Agent Interface Core reports an old program secrets file or AWS accounts
folder it no longer uses, a line above the agents says where it still is, the
names in it (never their values) and the agents that used it. Dismissing the
line hides it and leaves the file on disk.

Other grants show their status as **Active in launch**, **Configured (next
launch)** (for launch-carried grants such as folders, files and Docker,
recorded and enforced from the agent's next launch when the agent is offline or
the grant was added after its current launch started), **Path missing**,
**Revocation pending**, **Recorded only (unsandboxed)**, or **Status unknown**.
**Status unknown** can mean that Core could not reach the grant's machine. You
can't change such a grant's level, but you can still revoke it.
Repository changes and browser holds apply live. Revoking launch-carried access
excludes it from future launches and immediately starts stopping affected
running launches. When a running agent is using a folder, file or Docker grant,
removing it from the agent's rows first names the agent it stops: choose
**Revoke** to go on, or **Keep** (or Escape) to leave it. While a launch is stopping, **Access** shows a
**Revocation pending** card above the agent's rows and hides restart choices
until Agent Interface Core confirms the launch has cleared. If the only
pending revocations are SSH sign-ins, restart choices stay available so you
can end open connections. The card names each affected server. If Core
cannot confirm the outcome, the pane shows **Revocation not confirmed yet**.

When saved changes need a restart on a running agent (such as execution mode,
**Skip prompts**, account selection, **Development Access**, CLI extras, or
launch-carried grants), **Access**
lists all pending changes together above the agent's rows and offers three
choices. **Apply on next restart** keeps the saved settings and sends no
restart request. **Ask agent to restart** sends a message to the running agent
and marks the request as asked, never as done. If the agent was re-registered
first, nothing is delivered and **Access** refreshes. If delivery cannot be
confirmed, **Access** tells you the request may have arrived and does not retry
on its own. **Restart now** shows all pending changes together, asks for a
short reason (1 to 500 characters, required by Agent Interface Core), and
restarts the agent into a fresh session. If pending changes or the running
launch changed first, or if the answer is lost, **Access** closes the
confirmation, refreshes the record, and asks you to confirm again without
resending on its own. An accepted restart stays in progress until it completes,
fails, or becomes unknown, and **Access** refreshes the agent afterward to show
whether the new settings are live.

Live changes apply at once and offer no restart. Stopped agents note that saved
changes take effect on the next start. When the running state or pending status
is unknown, **Access** reports it as unknown (never as stopped or unchanged)
and hides **Restart now**.

**Manages** is what the agent may do for others:
whether it manages no agents, a team, or the whole profile, and the ten
capabilities, each with Agent Interface Core's sentence on what it lets this
agent do. A capability can be switched only once that sentence has been read.
A team lists the agents added to it by hand, which can be removed there. From
an Agent Interface Core that tells who is in a team because they stand below the
agent, these follow, marked **by its place**, and each swarm below it has one line
with how many agents it is. To take an agent out that is in by its place, change
**Answers to** under its **Role**; a swarm's agents leave when the swarm ends.

The toolbar's chips narrow the list, each with how many agents it keeps:
**All**, **Manage others** (those set to manage their team or every agent),
**Unsandboxed** and **Uses a browser**.

**Bulk edit**, in the agent list's toolbar beside the filter chips, makes one change to several agents
(**Done** leaves it):
tick them in the list, then add a repository, folder or Docker grant, revoke
one grant or, chosen as such, every grant of a kind, or set a capability. To
revoke access to a single file, open its agent, or revoke every folder and file
grant.
**Apply** shows each agent's result, and lists any chosen agent it was not
sent to, with why. Agents this version can't change can't be chosen.

Its **Browsers** row has a switch for each named browser. A named browser is a separate
Chrome profile that you sign in to once; an agent holding a browser can act in
its signed-in sessions. Make one under **Browsers** with **New browser**.

**Browsers** is one column of cards under **BROWSERS**, one per browser,
with **New browser** after them, each naming its sites
and who is using it now (**Take it back** ends an agent's hold and closes its
tabs at once; while you are using it yourself, **Done** closes its Chrome so that
agents can have it again; **Watch** opens it in a Browser view, as described under
[A signed-in browser an agent holds](#a-signed-in-browser-an-agent-holds)) or
how many agents may use it, with **Open it yourself**, which opens its window for
you to browse and sign in.
Only one agent drives a browser at a time. Click a card to open it in place,
closing the one open before; click it again to close it. An open card shows
**Signed in** (its sites, when its session was checked, and, while nobody is
using it or signing in, **Open it to sign in to another site**; the check knows only some
sites, so the browser can be signed in to one that isn't listed), **Agents** (who may use it, acting as you on its
sites, with **Let an agent use it**),
**Given out by** (the agents with the profile-wide **Named browsers**
capability, with **Let an agent give named browsers out**), **Limits**
(**Keep agents on these sites**, and **Stop before the last button**, which
asks the agent's browser tool to wait for you before posting, sending or
paying), **Recent use**, and **Remove browser**, which asks before it signs
out and deletes that Chrome. If another window or client changed a browser's
limits after its card was drawn, a switch there is not made: the card shows
the limits as they are now and says so, and you switch again if you still
want to.

A machine does one thing at a time for its browsers, and opening a sign-in or
taking a browser back can take minutes. Until it is done, the buttons of that
machine's other browsers rest and say **Waits for** the browser it is busy with.
You can still change browsers on other machines and what your agents may do. If
Agent Interface Core refuses, the browser's card, or the agent's request, says
why until you try again there. When another window, agent or computer keeps the
machine busy, it asks you to try again shortly. If Agent Interface Core can't
say in time whether something was done, that is said there too: check what the
browser shows before you try again.

You can close **Access** meanwhile. If something about a browser wasn't done, or
its machine hasn't confirmed that its Chrome stopped, the status row counts it
beside **Access** until you have seen it. **Access** then opens on its browsers,
where the browser's card says it until you try again there or close **Access**.
What is said of an agent's request also stands in
[Waiting on You](#waiting-on-you).

**New browser** adds a card at the top: name it, say where it opens and
**Open it** (**Cancel** drops it), sign in inside the Chrome window that opens
(**Show the window** brings it back), choose the agents that may use it and
whether to keep them on its sites, and **Save browser**. If Access sees a
different agent take a selected name before you save, or no agent of that name
any more, the name leaves the card. Choose the new agent with **another agent**
if you want it to use the browser. **Discard** signs out
and deletes that Chrome, unless it was saved in another window or on another
computer meanwhile: then it only closes the card. A browser left signing in
offers **Finish signing in** on its card later.

### Give an agent's swarms tools and folders

The members of a swarm start with no tools and no folders beyond their own
work, whatever the agent that starts them has. If an agent's swarms always need
the same ones, set it once on that agent: in **Access → Agents**, choose it and
open **Swarm access**. A swarm and its members have no setting of their own here.

- **Development Access** lets each member read and run the installed developer
  tools, as the switch of that name does for one agent.
- **Add a folder** gives a folder to read. Choose **External, read-only** for one
  outside the profile's Dedicated Workspace Root.
- **Add a repository** gives **Read**, or **Read + issues** to write issues and
  comments too. No swarm starts with more than that.

This works for an unsandboxed agent too. **Development Access** in its own list
is then unavailable, as that switch is for the agent alone, but the members of
its swarms start sandboxed and can have what you set here.

A member can also open a [preview browser](#an-agents-preview-browser) for the
pages it serves itself. That needs no setting and has no switch here.

A swarm still starts when Core can't give its members all of it, such as a
folder that is gone or tools that its machine doesn't have. The answer to
whoever starts the swarm then warns of each part that was left out.

To know before a swarm starts, choose **Check** beside **What a new member gets**
at the end of the row, when Agent Interface Core offers it. Core tries each tool
as a member would, which takes some seconds and creates nothing. The list says
first what a member would lack and why, then what Core couldn't find out, then
what it gets. A tool marked **Runs with Development Access** needs only the
switch above. Hold the pointer over a tool to see its version. The answer isn't
kept up to date by itself: after you change the setting, or when the agent has
moved to another machine, it is dimmed and says **Before the last change**.
Choose **Check again** then. The tools are tried for the CLI a member gets when
the swarm names none, which stands beside the machine.

Which swarms a change reaches depends on Agent Interface Core, and the sentence
above the settings says it. The agent itself gets nothing by it.

- Under **ITS NEW SWARMS**, it reaches only the swarms the agent starts after it.
  Swarms already running keep what they have, and only the profile owner can
  change it.
- Under **ITS SWARMS**, it counts for all of the agent's swarms, running ones
  too. Added access reaches a member by its next pause or start, unless the
  swarm's line says otherwise. Removals can take longer (see **Revocation
  pending** below). The profile owner can change it for every agent. A top-level
  orchestrator can change it for agents below it, never for itself, and only
  with folders and repositories it could grant them directly.

Under **ITS SWARMS**, each running swarm has a line below the settings. With
nothing set, only swarms that still have something, or may, are listed.

- **Revocation pending** means members still have something you took away.
  The line shows what they kept and how many still have it, if known. A member
  can keep that access for as long as its turn lasts. There is no time limit.
  To end that access at once, stop or restart the member. If its session ended
  but something it started is still running, Core asks its machine to stop it.
  The warning stays if Core doesn't answer.
- **Not known**: Core can't say that nothing more is there, for example because
  a machine is away. The line says what may still be there, if Core can tell.
- **Doesn't have it** and **Has a part**: the rest doesn't come by itself. The
  line says why, as far as Core says.
- **Waiting**: at least one member gets the rest by its next pause or start.
- **Has it**: every member has all of it.

The closed row says the most pressing of these before what is set.

A swarm that ran before Core counted the setting for running swarms gets more
access from it only after a save by the profile owner or by a top-level
orchestrator that could grant the entire setting itself.

To save the setting unchanged, choose **Apply again** beside **Running swarms**.
The button appears when Core says the owner's save would give a swarm more.
It sends the setting as it is, for all of the agent's swarms at once.
Repositories then count at once. A member that needs a folder or Development
Access gets it at its next pause, restarted with its conversation kept. What
the members of such a swarm were given at their start or one by one stays,
whatever is set here, and its line says so. It ends with the swarm.

When Agent Interface Core refuses a change, the row says why, shows what is
still saved and keeps what you typed. If the agent's access changed elsewhere
first, nothing is overwritten: the row shows the setting as it is now, and you
can make your change again.

Core checks every grant again on each change. One it no longer accepts, such as
a folder on a machine that left the profile or outside a Dedicated Workspace
Root that changed since, holds up all other changes, even removing a second one
like it. **Remove all** then clears the list at once and
leaves **Development Access** as it is. A grant that this version can't read is
listed, and stays unless you choose **Remove all**.

### Allow or limit CLI extras

An agent's CLI can bring things along by itself, beside what you grant:
**Hosted connectors** (connectors that come with the CLI's account),
**Account-synced skills**, **Built-in skills** and **Plugin tools**. In
**Access → Agents**, choose the agent and open **CLI extras** to allow or
switch off each of them.

Each switch holds the saved choice. The line under it says what is known of the
running session, which can differ: a choice reaches the agent when it next
starts, and the row says **The saved choice applies at the next start** while
one waits or the agent is stopped. Where a badge limits the choice, it says
**The next start uses the saved choice, but it may not hold** instead. Switching
one changes only that one.

How far a choice holds depends on the CLI and its version. A badge and a note
from Agent Interface Core say so:

- No badge: Core reports that the choice is enforced, or the row says **This CLI
  has none of them** and there is nothing to limit. Only where the choice is
  enforced can the row say that the running session does not have them.
- **Partly supported**: the choice holds in part, and the note says which part
  doesn't.
- **Not supported**: this CLI version offers no way to hold it to the choice.
- **Not verified**: Core has not confirmed that the choice holds for this CLI
  version.

With any of these badges, a switch that is off does not mean that the agent
lacks them. While the agent is not stopped, the row says that the running
session has them, that this is **Not confirmed**, or that it is not known.

These are the CLI versions checked on 20 December 2026, and how far each offers
a way to limit what it brings along. **None** means that the CLI has none of
them:

| CLI | Hosted connectors | Account-synced skills | Built-in skills | Plugin tools |
|---|---|---|---|---|
| Codex 0.177.1 | No badge | No badge, with the exception below | No badge | No badge |
| Claude Code 2.1.353 | Not verified | Not verified | Not verified | Partly supported |
| Antigravity 1.6.1 | None | None | Not supported | Not supported |
| OpenCode 2.5.1 | None | None | No badge | No badge |

- **Codex**: its account-synced skills come through its plugins feature, so
  they stay off while **Plugin tools** is off, and allowing them then shows
  **Partly supported**; **Plugin tools** can be on without them.
- **Claude Code**: Claude accepts the settings for hosted connectors,
  account-synced skills and built-in skills, but their effect in a signed-in
  session is unverified, so they show **Not verified**. For **Plugin tools**,
  Core targets plugin sync, plugin MCP servers, artifacts and selected bundled
  plugins while keeping project instructions; project settings may override it,
  and third-party hooks and scripts may still run.
- **OpenCode**: skill rules match by name, so suppressing **Built-in skills**
  also hides Core or repository skills named `opencode`, `report`, `browser`
  or `codemode-agents`.

Limits change with CLI versions. The badge and note in the app are what holds
for the agent you are looking at.

The closed row names what is allowed, or **None** when all four are
known to be off. It adds a short warning when a limit applies, some of them are
not known or a change waits for the next start. When Core can't be read or
doesn't say, it shows **Not known**, and what is not known has no switch. If
Core reserves a change for the profile's owner, it refuses it and **Access**
says so.

### Give an agent SSH access

Only the profile owner can add a sign-in. Both the agent's machine and the
server need OpenSSH 8.9 or later. Load the key in your SSH agent on the
machine where the agent runs. Interface never asks for a private key,
passphrase or key path.

1. In **Access → Agents**, choose the agent and open **Docker and SSH**.
   Click **Add a server**. If Core is too old, the row tells you here.
2. Enter `user@host`, `user@host:port` or a name from your SSH settings
   and click **Check**. Check the resolved account, host and port. For a
   new server, or one whose key changed, compare each fingerprint with the
   server's own key through a trusted channel before ticking the box. A key that differs from your
   known hosts stops the form. **Server key changed** means the agent already
   has a sign-in at this address under another key. In both cases, find out
   why before you continue. To replace the old sign-in, switch it off first.
3. If the server is another machine in this profile, read the separate
   warning. What the agent runs there has the full authority of the account
   it signs in to, which may include control of Core and this profile. The
   sandbox limits of a sandboxed agent still apply to what it does directly
   on its own machine. Confirm only if you accept that access.
4. Choose one loaded key and click **Let AGENT sign in**. Changing the
   server text requires a new check. You can switch between the listed
   keys without repeating the check.

The agent can do anything the remote user can do, including reaching other
systems. Core checks the server key and remote user. A different name or
port can reach a server with the same key. The signing key stays in your
SSH agent. On an unsandboxed agent the grant is only recorded.

Some servers are refused at the check. For GitHub, give the agent repository
access instead. The agent's own machine needs no sign-in. A server reached
through a jump host or proxy can't be added.

Each sign-in shows its state:

- **Ready** means Core can offer the key now. Only a sign-in attempt shows
  whether the server accepts it.
- **Configured (next launch)** takes effect when the agent next starts.
- **Key not loaded**: load the key on the agent's machine, then check again.
  On a Mac, run `ssh-add --apple-load-keychain`; if the key's passphrase is
  not in your Keychain yet, run `ssh-add --apple-use-keychain` once with the
  path of the key. On Linux, run `ssh-add` with the path of the key.
- **SSH agent unavailable**: Core can't reach an SSH agent on that machine.
- **Client unsupported**: OpenSSH on that machine is older than 8.9.

A refused sign-in shows Core's
message and the time. An older server or a client that cannot prove which
server it reached can cause this refusal. If the reply to an add is lost,
Interface reads the agent's access. If that read fails too, **Read again**
checks access without resending the grant.

Switch off a sign-in to revoke it. New sign-ins are blocked immediately.
An existing connection may last until the agent stops. Restart the agent
to finish a pending SSH revocation. To change a sign-in, revoke it and add
a new one. Bulk edits leave SSH sign-ins alone.

### The machine's signed-in browser

Each machine of a profile can have one default signed-in browser, marked
**Default** on its card, that agents share site by site instead of being
given the whole browser, so its card has no **Agents** or **Given out by**,
and an agent's **Browsers** row counts the sites there it may use, while it
runs on that browser's machine. Until this
machine has one, **Signed-in browser** at the top of **Browsers** offers
**Add a site**, which makes it. A named browser that Agent Interface Core
already shares site by site is shown the same way, without **All agents**.
On both, **Keep agents on these sites** is always on: an agent's pages open
only on the sites it may use. Every site shares the browser's sign-ins, so
keep an account you want apart in a browser of its own. Its open card has these parts:

- **Sign-ins**, under **NEEDS YOU** above the browsers: agents asking you to
  sign in to a site, with why and when
  they asked. **Sign in** opens that site in the browser's own Chrome window;
  **Decline** refuses it. A request to **Sign in again** renews a sign-in the
  agent already uses and lets nobody new use the site.
- The sign-in card, while you sign in: sign in in the Chrome window, then
  press **Done**. On macOS, **Done** quits that Chrome so it keeps the
  sign-in; if it can't, the card asks you to quit it (⌘Q) and press **Done**
  again. On Linux, close that Chrome's last window before **Done**. No agent
  uses the browser meanwhile. **Done** lets the agent
  that asked use the site, plus any agents you pick on the card, or, on the
  default browser, **All agents**, which starts as the site already has it.
  If you closed the window, **Done** still
  works when you signed in before closing it; otherwise press **Cancel**,
  which lets nobody new use the site. Agents that could use it already
  still can; to stop them, use **Remove access**. If Agent Interface Core can't confirm the
  sign-in yet, the card stays and says why.
- **Sites**: each site by its exact address, with the agents that may use it.
  Add an agent from its menu. **All agents** lets every agent on that machine,
  including ones added later, act as you on that site; it's off unless you
  turn it on. **Remove access** stops every agent from using the site but
  never signs the browser out of it. While you sign in, the sites can't be
  changed and no other site can be added. **Add a site** takes an address, opens
  Chrome there for you to sign in, and adds its site when you press **Done**.
  If another window changed a site's agents after its card was drawn, the
  change is not made and the card waits until it shows the sites as they are
  now.
- **Waiting**: the agents waiting to hold the browser, in the order they
  asked. An agent holding it that stays idle (10 minutes by default) lets it
  go to the next one, and the card says when. **Take it back** ends the hold at once; the card says **Taking it
  back…** until no agent holds it. The card's head counts the agents waiting.

Agents' requests also wait in [Waiting on You](#waiting-on-you), where
**Done** lets only the agent that asked use the site; give it to more agents
here.

The agent's **GitHub** row starts with **Acts as** once the profile has a
GitHub credential: **Default** follows the profile's choice, while **Bot** or
**You** set this agent apart from it. Agent Interface Core enforces who may change it
and shows its refusal if a change isn't allowed; agents below it don't inherit
an override.

If the list shows a replacement while you press a control, releasing it
won't change the new agent's access. When a refresh removes a pending
choice, Access tells you which agents are no longer listed and which
were replaced. Choose any replacements you want to include and check the
remaining names before you press **Apply** again. If the agent shown
under **Answers to** was replaced, choose the role again.

If another agent takes a name you chose, a profile home that checks
registrations refuses to give it the access you meant for the previous
agent. This includes changes to roles, teams, an agent's GitHub identity and
the agents of a signed-in browser's site.
Access names the replaced agent and refreshes the list. Choose again if you
want to change the new agent's access. In a bulk edit, successful changes to
other agents stand. If a required registration is missing, Access sends
none of the edit and tells you whom to choose again. If the home check
fails, Access shows why and sends nothing. Older homes that lack the check
still apply changes by name.

For other refusals — adding a grant, a bulk edit,
creating, saving or cancelling a new browser, adding a browser user or giver,
or confirming a browser deletion — the form or selection stays intact with the
refusal shown inline (and open repository and folder drafts are preserved
across navigation until confirmed or cancelled). Refusals say why in plain
words: which capability is missing, that the agent is outside the scope, that
an agent can't change its own access or manage one of its own role or above,
that only the profile's owner can change it,
that a folder is outside the Dedicated Workspace Root, that a machine is
unreachable or gone, or that the agent changed underneath the edit, with what
changed; the agent is then shown as it is now. If Agent Interface Core reports an access record of an unsupported schema version,
with an unknown confinement mode, or missing required fields or capabilities,
Access displays the whole record read-only rather than hiding it or letting you
overwrite it. An unrecognized role, scope, repository reach, extra capability,
grant, status, access level or GitHub identity locks only the affected control,
row or section read-only (with unrecognized grants, and browser grants not in
the currently read browsers list, listed under **Other**). If an
access-record read returns an unreadable success reply or wrong-agent reply, or
an access-record or bulk change returns an unreadable success reply,
wrong-agent reply, omitted bulk result or uncertain (`outcome_unknown` /
`internal`) refusal, Access keeps the affected agent read-only until a fresh
read replaces it (an HTTP refusal with an unreadable error body reports its
status without locking the record).

### The GitHub tab

**GitHub** is where you choose who the profile's agents act as, where its
GitHub App is set up and checked, where you sign in with your own GitHub
account, and where you set the Git author of agents' commits. All of it is
changed only on the profile's home machine; on another machine the tab shows
the same state without its buttons and names the machine to open instead.

The tab always has two cards. **ON GITHUB** holds **Agents act as**, **GitHub
App** and **Your account**; **GIT AUTHOR** holds **Name** and **Email**.
Each row says what it holds; choose it to open it in place. While a step is
under way, a form is open or the App has a problem, its row stays open.

**TOOLS ON THIS COMPUTER** stands above them while Agent Interface Core names a
tool that agents in a sandbox need for GitHub and can't use here yet: Git or the
GitHub CLI. Each line is what Core says to do. Do it, and the line goes by
itself, or says what is next. Where only Core's service has to start again, the
line has a button, **Restart the service**. If agents run on this computer, it
asks first. They keep running while the service restarts. Once the service is
back, Access checks the agent list again. If the restart fails,
the card gives the command to run in a terminal. The card speaks only of the
computer you sit at, also where GitHub is changed on another machine: open Agent
Interface on the profile's other computers to see theirs. It stops nothing else
on the tab, and an Agent Interface Core that doesn't report these tools shows no
card.

**Agents act as**, shown to the profile's owner, sets the profile's default:
**Automatic**, **Bot** or **You**. The row says who agents act as now,
marked automatic when **Automatic** chose it. An agent set apart in its own
**Acts as** row keeps its own.

**GitHub App** shows the App's bot, what GitHub last said of it (**Connected**,
**Suspended**, **Uninstalled** and so on) and how many repositories it
reaches; opened, it shows any problem, each installation with its
repositories and what GitHub granted. Repositories and permissions are
changed on GitHub: use the gear on an installation to open its settings.
Without an App, choose **Set up a new App** or **Connect an existing App**. A
new App asks GitHub for the permissions listed with it; the **Actions** and
**Workflow files** rows say whether it may also change them, and open to a
switch with its risk. Setup opens Agent Interface
Core's own page in your browser to register the App on GitHub, then walks
through three steps, shown as a card with the step and the one thing to do
next: install the App on your account or an organization (**Install on
GitHub**), wait for an organization admin's approval (**Copy the approval
link** to send them), and confirm the installation. Before **Confirm**, the
tab lists each installation with the repositories it covers, and what
confirming changes: who each agent acts as before and after, and repositories
granted to it that the App still doesn't reach. If that changed after it was shown, the
tab shows it again and asks you to confirm once more. **Cancel setup** stops
an attempt at any step; a connected App stays. With an App, **Verify again**
checks it. If verification fails, the App's row shows the reason Core gives.
**Replace with a new App** asks first. The old App stays in
use until the new one is confirmed, and the same two rows say what the new
one may write. The App's private key never passes
through Agent Interface.

**Your account** says whether your `GITHUB_TOKEN` is stored, and since when.
Opened, **Paste a token** is the primary option and opens the form to store a
personal access token. Agents using a personal token act as you with that
token's permissions. The GitHub App acts as a separate bot with
per-repository tokens. When
Agent Interface Core reports supported token kinds, the token form lists
classic token scopes and fine-grained permissions separately as Core sends
them, and shows any unfamiliar token kind by name alone. Fine-grained
permissions are for GitHub intake only. That list does not verify your token or
show whether it can push code, write pull requests, or edit workflows. You can
open GitHub from the form to create a token. When the form opens or you return
to the active window, it checks the clipboard once for a `ghp_` or
`github_pat_` token. Only an empty, focused field can be filled. Paste manually
to replace it. **Save** sends the token to Core, replaces any stored token, and
never shows it again. **Remove** asks first, and agents acting as you are
refused on GitHub until another token is stored. When Agent Interface Core
reports device sign-in is available, **Sign in with GitHub** shows a code to enter on GitHub's page
(**Copy code**, **Open GitHub**) and which agents act as you once you do. When
Core reports sign-in is unavailable, the sign-in button is hidden. The tab
follows an active sign-in until you are signed in, then shows your account and
its scopes, or why the sign-in didn't finish, until you leave the tab. When the
profile already has a GitHub credential, signing in asks first and says what
Agent Interface Core changes.

**GIT AUTHOR** is the name and email agents' commits carry. Open either row:
**Set the Git author** or **Change** takes both; **Remove** clears it.

## Pro

The free plan lets you run one profile on its home computer.
Pro adds more profiles on a machine, more machines in a profile,
and sharing and Connections with other people's profiles. Pro starts with a
7-day free trial; Founding Members who start by December 31, 2026 get one
month. No credit card is needed.
Agent Interface Core keeps the licence and decides what is allowed; Agent Interface
shows the plan and asks Agent Interface Core to sign in.

**Settings → Pro** shows the plan (Free, Pro Trial, Pro or Owner), what it
allows next to what Pro adds, when it ends and the account's email. On Free it
offers **Start free trial**, or **Claim your free month** while the Founding
Member offer is open, and **Sign in** for an account that already has Pro. Once
Pro can be bought, the button reads **Keep Pro** during a trial and in Pro's
last days, and **Renew Pro** after it ends; until then there is none while Pro
is on, and **Sign in** after it ends. A Founding Member's plan says until when
it is free. The website opens in your browser, and the app waits while you finish
there, then shows your plan. **Open browser again** reopens the website, and
**Cancel** stops signing in. If the browser can't hand the sign-in back, the
website shows a one-time code: choose **Paste a one-time code**, paste it and
choose **Verify**. If signing in fails or times out, the app says why and
offers **Try again**. Until Pro sign-up opens, the page says so and offers
**Check again**. **Forget this account**, confirmed with **Forget account**,
takes the account off this machine, which goes back to Free; Pro stays with
your account, and nothing is deleted.

A **Pro** tag marks the places Pro adds to: the Connections header, **New
profile** in the profile picker and Settings → Profiles, a profile's
**Machines**, and **Share with a profile** in a Document's or Sheet's
**Share** menu. Reaching one without Pro opens a Pro card in that place, not a
refusal: it says what Pro adds, with the same start button, **Sign in** and
**Not now**. After Pro ended it says so, with **Renew Pro** or **Sign in** as
above and **Plan details**.

If you sign in with Pro or a trial, what you began goes on by itself. On
Free, the invitation comes back and the app keeps your connection request,
new profile's name, join code or Document to share. If you get Pro later,
click once to go on. Signing in carries on if you close the card.
The place you left then waits for one click to go on.

In Pro's last 7 days a banner in each workspace window says when it ends, with
**Plan details** and, once Pro can be bought, **Keep Pro**. That signs in right
in the banner, which says "Pro continues" for a few seconds once it's done;
**×** hides the banner until the days left change. When Pro ends while the app
is open, or on the day it ends, the banner says so, with **Renew Pro** or
**Sign in**, and **See what's locked**, which opens Settings → Profiles.
The banner and Pro card show counts of locked profiles, stopped machines
and paused Connections. They show only counts above zero that Core reports.
When Pro comes back, the banner says how many profiles were unlocked if
Core reported a positive count.
In a narrow window the banner keeps one button. In the last days that is
**Plan details** while Pro can't be bought.

The first profile you create or join on this computer is its **main profile**.
If you created it here, you can keep using it here when Pro ends, without
sharing it across machines or using Connections. Every additional profile
needs Pro on this computer.

If you joined the main profile here, even if it's your only profile, it
needs Pro on this computer or a valid licence its home sent here for that
profile. That licence can keep the profile open offline until it expires.
If this computer is offline when the home renews, it can miss the new licence.
Renew Pro on the home computer and reconnect the machines. If the home
already renewed, just reconnect. The home sends the new licence, and Core
reopens the profile automatically once it has a valid licence again.
Start any stopped agents again.

Nothing in a locked profile is deleted. **Settings → Profiles** and the
profile picker mark it **Locked**. Choose it in the picker to see the Pro
card. If another profile is available, you can use that one instead.

## Rename and save changes

Changes saved to the library elsewhere refresh automatically. Double-click the workspace
name or the active tab's name to rename it. An inactive tab must first be selected.
Command-R renames the active tab; Command-Shift-R renames the workspace.
Right-clicking any tab opens options to rename it, pin or unpin it, attach
another session to its focused pane when that pane is occupied, move its
complete layout to another workspace or close it; drag a tab to reorder it. Workspace options also offer
**Rename**. A tab changed by another window must have its options
opened again before editing it.

The original name starts selected; Enter saves it, Escape or
clicking elsewhere cancels, and Ctrl-U clears the field. Names are limited to 80
characters. A failed save retains the edit and offers **Retry saving** or
**Discard**. A tab or workspace reorder dropped while that save was running is
kept until **Retry saving** succeeds, and dropped if you choose **Discard**.
Discard restores the last shared arrangement and
resumes polling with surviving local navigation. Panes that remain displayed keep
their connections.
A conflicting peer edit refreshes the saved arrangement and asks you to repeat
the edit.
Renaming does not change tmux sessions.
Navigation and pane expansion stay local. Attached
sessions start on the source’s current window. An attached session has one row
above its terminal naming it on the right. When it has several windows, their
names share that row: click one to view it without switching other clients.
The chosen window is remembered locally when switching workspace tabs; reopening
the library starts from the source's current window again.
The list follows tmux within a few seconds of a change. Custom tmux
prefix bindings, terminal input methods
and key-release events are not yet wired into the product UI.

## Read answers and documents

In a workspace with a profile, **Decisions** (Waiting on You) and
**Responses** open from the status row as quick views, and **documents** or
**sheets** in an empty pane open the Workspace pane to read what Agent
Interface Core keeps for you. A bar at the top of the Workspace pane switches between
**Documents** and **Sheets**; the grid button at its left, or Escape at a
view's top level, returns the pane to the new-pane chooser. An opened document
or sheet has its own bar instead: **Documents** or **Sheets** at its left goes
back to the list, then its title and writer, then its controls. Escape goes
back to the list too, unless the document's page uses that key itself. On Linux
an Escape that finishes a word you are writing with an input method, as for
Korean, leaves the document open, and the next one goes back; and
the page gets what you type once you press in it, until you press elsewhere;
without a press, Space, Shift-Space, Page Up, Page Down, Home, End and the up and
down arrows scroll it. In a pane
narrower than 900 points the way back is its arrow alone and the writer is
left out. When a
conversation in the view has a draft or a message not yet delivered, the view
says so first; leave again to discard it. Authored records cannot be edited.

Text written in Markdown, such as a message, an answer, a review, a skill or a
policy, shows its code in the same colours as **Code** does when the fence names
the language, as in ```` ```rust ````. Known are Rust, Python, JavaScript,
TypeScript, JSON, TOML, YAML, shell and Markdown. Other code stays in one
colour, and so does the code of an answer that an agent sent as separate blocks
instead of Markdown. At most 16 KB of the code in one text is coloured: a block
that would go past that stays in one colour from its first line to its last. In
a text over 2 MB, all code stays in one colour.

### Responses

**Responses** holds the answers agents gave to your questions: a list on the
left, the answer you chose open beside it, each scrolling on its own.
**All agents** lets you filter by the authors on the page and the agents
in the profile. If the agent list is ready, you see those choices and the
authors' CLI badges as soon as you open Responses. You can read answers
while the list of agents loads. If a refresh fails, the filter and badges
keep using the last list of agents.
**Unread** lists the answers you have not read, pinned ones first, and keeps
those you open until you leave; **All** lists every answer not archived,
newest first; **Archived** lists the ones you archived. A corrected answer is
listed once, at its correction, and is unread again. The search button, or
`/`, finds answers by question, answer or agent; each list keeps its own
search, cleared when you go to another.

Opening an answer marks it read. The reader shows who answered and when, your
question (a long one shows three lines until you choose **Show all of it**),
the answer, the plan item it is part of (choose it to open that item in
Plans), and what follows from it, which is
not a pending approval. When the view is too narrow for both, the list and
the open answer take turns; the back button returns to the list. An answer
stays open on its tab: another tab, another agent, another page of answers or a
search that leaves it out closes it. In a narrow view, Esc in an open answer
goes back to the list. An answer corrected while you read it shows the
correction, read; on an older page that does not hold the correction, a note
says so and **Read the correction** opens the correction itself. A wide table scrolls sideways. Pin an
answer to keep it at the top, or archive it: the next answer opens, and
**Undo**, or **⌘Z** (Ctrl-Z on Linux), brings it back. **Restore** returns an
archived answer to the list. Pins and the archive are kept by this app on this
computer; nothing leaves Agent Interface Core. A correction whose first answer cannot be read yet
cannot be pinned or archived until it can. Up and Down move through the list, P
pins or unpins and E archives. The list reads the newest 500 answers; **Older
responses** reads further back.

### Waiting on You

**Waiting on You**, opened with **Decisions** in the status row, holds the
decisions your orchestrators put to you, oldest first, as one queue, under any machines asking to join the profile (see
[Approve a machine that asks to join](#approve-a-machine-that-asks-to-join))
and any agents asking you to sign in to a site in their machine's signed-in
browser; a request from another machine names it, as its Chrome window
opens there. **Sign in** opens the site in that browser's Chrome window and
**Decline** refuses it; once you have signed in, **Done** lets the agent that
asked use the site, and **Cancel** lets nobody new use it (agents that
could already still can). A refused answer stays on its
card with the reason. An agent that asks you to
[take over the browser it holds](#a-signed-in-browser-an-agent-holds) waits here
too, with its reason and **Open window**, and then **Done** while you have the
window; for one on another machine the card says where to answer. To let more agents use the site, see
[The machine's signed-in browser](#the-machines-signed-in-browser).

Agents can also [ask to run commands outside their sandbox](#answer-a-command-request).
You answer these requests directly on the card. If the program changed after
the agent asked, Core refuses the approval and says so on the card. The
request stays open there until you deny it or the agent withdraws it; ask the
agent to request the command again. Core can also refuse a command meant for
GitHub, where repository access under **Access** applies instead.

Each decision card says who asks and what it is about, then the question. The
first card is open; choose a card's top line to open or fold it. A folded card
keeps its question and one line of its outline, and a check once it has an
answer. An open card shows, in order, what the agent wrote: its outline, the
documents and Videos it linked to (choose one to open it in a pane), its background,
and the options, each with what the agent says it sets in motion; the recommended
one says so. Choose an option, write a note, or both; a note alone is your own
answer. Choosing an option again clears it. Enter in a note starts a new line.
A note takes text only: the card says so when you paste a picture into it.
Pictures the agent put in the background show where it put them, with what they
show under each. Those that belong to one option, and its Videos, stand on that
option; choosing one there opens it and leaves your answer as it is. Choose one to see it over the whole window; Escape or another
click closes it, and the keys go back to your note if you were writing one. You
can answer while a picture is still being read. When one could not be read,
**Try again** reads it once more; one that is no longer there says so and keeps
its text; and one the app can't draw, such as an AVIF picture or one over 32 MiB,
has **Open its Document** instead. A Video shows its picture with its length,
then its title and what it is about. Choose it to play it in a pane, in the
version the agent asked about.
Under the background are the plan item your answer unblocks (choose it to open
that agent's plan) and **Sources the agent had**: documents, sheets and Videos open in a pane, responses in **Responses**, and issues
and pull requests on GitHub. **Hide context** puts the background and these
away, and **More context** brings them back. Your answers stay.

Decision answers wait for you to submit. The bar under the queue counts the answers
ready and says which agents receive them, one message each; **Submit**, or
**⌘↵** (Ctrl-Enter on Linux), sends them all at once. One submission holds at
most 100 answers and 128 KiB; past that, the first ones go and the rest stay
ready for the next. A card being sent cannot be changed until Agent Interface Core
answers. Each answer is judged on its own: one refused stays on its card with
the reason, or, when its question has left the queue, is listed above it. An
answer to a question reworded since you wrote it is held: read the question
again, then choose an option or **Keep my answer**; editing the note alone
does not take the new wording. An answer whose note is over 2,000 characters
waits until it is shortened, one whose note holds hidden characters that turn
the direction of writing waits until they are removed, and one whose
question no longer takes a note waits until you discard the note. When Agent Interface Core
does not confirm a submission, **Submit again** sends the same answers, which
are taken once; **Change answers** unlocks them instead. If sending them
again is refused, the earlier submission is still unconfirmed and stays. Unsent answers stay while you close Waiting on You or switch workspaces.
Notes and unconfirmed submissions are also
[saved on this computer](#documents), so they return after you disconnect the
profile or restart the app. An option you chose without a note, and had not
submitted, is not saved.

**History**, at the right of the bar, lists the decisions answered, withdrawn
or replaced, by the day they closed. Open one to see the question as it was
put to you, what happened next, and its trace: the links the agent had when it
asked. Escape closes the agent list or the open decision first. An answer
cannot be edited; to change your mind, tell the agent.

#### Answer a command request

In **Waiting on You**, check the agent, machine, folder and every command
before you answer. Commands run outside the agent's sandbox with the sign-ins
on that machine. The output goes back to the agent. The task, intended sign-in
and target are the agent's statements. Core does not verify those statements.
Some tools may also run code from the agent's folder. Look for the warning
under each affected command.

The card shows the resolved path and quotes each argument separately.
For example, `["a b"]` is one argument and `["a", "b"]` is two. Invisible
characters appear as escapes such as `\u{200b}`. In Hebrew or Arabic names
and folders, right-to-left letters and some digits appear as escapes such
as `\u{5d0}` so arguments and path components stay in order.
A literal backslash in a quoted value appears as `\\`. Read the explanation
directly above each approval button to see what it allows.

- **Deny** refuses the whole request.
- **Run once** runs all listed commands in order, stopping at the first failure.
- **Allow these commands** also lets the agent repeat the named subcommands
  with any arguments after them. For example, allowing `git push` leaves the
  remote and branch open to change. Every command needs a subcommand for
  this choice to appear.
- **Allow any TOOL command** also covers other subcommands and arguments
  for that resolved executable. When other tools appear in the request,
  the button names the commands that will run once.

Both standing approvals apply only to this agent, machine and folder until
you revoke them in **Access → Agents → Approved commands**. A button sends
your answer immediately. If the reply is lost, the app checks the open
requests and, if necessary, the runs for that request. It never sends the
answer again on its own. If Core still lists the request as open, you can
answer again. A closed request with no visible runs leaves the outcome
uncertain.

### Documents

**Documents** shows lasting rich documents stored by Agent Interface Core: pinned
documents as cards at the top, then every other document on one line, the
newest revision of each, grouped by day: **Today**, **Yesterday**, **Last
week**, then by month. A line shows the title, **new** or **updated** until you
open it, the summary its author gave, the author and the time; hold the pointer
on the time for the exact date, whether the document was corrected and, on a
card, its summary. The
column at the left holds **Find a document**, which searches titles, summaries
and authors, then **All documents**, **New and updated** (with a dot while
anything is unread) and **Archived**, then **Written by**: each author, the
latest first, with when they last wrote. Choose an author to see only what they
wrote, and again to see everyone's. In a pane narrower than 900 points the
column folds into a search and a button in the bar that opens the same choices,
and pinned cards lie on their side, two to a row. Moving
to Sheets and back starts the list again without its search, shelf or author.

The sort button in the bar orders the list newest first, by title, or by
writer; choose the same order again to reverse it. While its menu is open,
Escape closes it and other keys wait. Choose **Add document** to
upload a local `.html` or `.htm` file (UTF-8, up to 32 MiB) from this computer;
the title is the first 240 characters of the filename without its extension.
The list holds the newest 500 documents; **Older documents** and **Newer
documents** step through pages of up to 500. Open a document and choose **More
from** its author in its **More** menu to follow that stable author even after
an agent is renamed or removed; the list then shows that author chosen. Adding a document clears
the search and shows every author's documents again, the new one among them. A document an agent
publishes appears within a few seconds, without leaving the list.

Hover a card or line, or move to it with the arrow keys, to show its pin and
archive buttons. **P** pins or unpins, **E** archives, Enter opens and **/**
goes to the search; Escape there returns to the list. Drag across a title,
summary or author to select it and copy it; a plain click opens. While you
search, or look at a shelf other than **All documents**, pinned documents are
lines like the others. A pinned card stays at the top until you unpin it, and follows the
document through its revisions; its picture is the page as you last opened it.
Archiving a document takes it out of the list at once; choose **Undo**, or press
**⌘Z** (Ctrl-Z on Linux), to bring it back (Undo stays for 10 seconds or until
you open a document). **Archived** shows what you archived, each with
**Restore**.
Documents never archive themselves; age changes nothing. Pins and archives
belong to the profile, are kept on this computer only and change nothing in
Agent Interface Core. A pinned document Agent Interface Core no longer has loses its pin.

A pinned card shows a picture of the top of its page, taken a moment after
you open the document. Until then it shows the document's summary, or its
title when it has none. When the
document has been corrected since, the card keeps the picture and marks it
**Earlier version**; opening the document takes a new
one. Pictures are kept on this computer only, in the `pictures` folder beside
the app's settings, at most 64 of them; past that the oldest goes, a pinned
document's last. A picture shows only in the theme it was taken in: in another
the card shows the summary or title again, until you open the document there or
go back.

An open Document has a
conversation with its author: **Chat** at the right end of the reader's toolbar. Choose it, or press **C**, to open it
as a card lifted beside the record, headed with who it is with and what it is
about; choose **Chat** again, the card's minimize button, press **C**
outside the message field, or press Esc in the message field, to close it again, keeping the draft. Enter sends
(as does **⌘↵**, Ctrl-Enter on Linux) and Shift-Enter adds a paragraph. The app sets no length limit; Agent Interface Core sets
its own. A message Agent Interface Core refuses, such as one over that limit, shows **Not
sent**: with Agent Interface Core's reason when it keeps the conversation, otherwise with
"Agent Interface Core refused this feedback. Your text is kept here." Each message includes a
reference to the exact record being read. In a stored conversation, if no
active responsible agent is named (for example, after an author retires), the
composer lets you pick an active recipient; one-way feedback checks that the
author is still registered before sending. A message shows **Sending…** until Agent
Interface Core answers, then the time it was sent, with a check once Agent
Interface Core has delivered it; **Not sent** offers **Retry**,
and **Edit** to move the text back into an empty message field. It is kept until
you retry, edit or discard it, and the next message waits for that.
When Agent Interface Core knows the record, the thread is the record's stored
conversation: your messages, the author's replies and the record's new
revisions, in order, with a **New** line before what arrived since you last
looked; it opens scrolled to that line, with what came before it above. A new
message shows as soon as Agent Interface Core reports it. With an Agent Interface
Core that does not report changes, the thread is read every five seconds while
open, and every 25 seconds while closed. While it is closed, **Chat** counts what
is new. **Earlier messages** loads older
ones. In a stored conversation, retrying an unconfirmed message with **Retry
the same request** is safe (it is stored once, waiting while any earlier
message's images finish uploading); for unconfirmed one-way feedback, the app
asks you to check with the author before sending again.
A message whose delivery failed after Agent Interface Core stored it offers **Retry**,
which delivers it again without adding it twice.

In a Document's conversation you can add up to four images to a message, such
as screenshots: paste them with **⌘V**, either copied image data or copied
image files, drop image files on the conversation, or choose them with the
image button beside **Send**. Drop on the conversation itself: on macOS, a file
let go over the document's page is refused and goes back. On Linux, Ctrl-V pastes copied image data; drop
image files or choose them with the button. When
what you copied holds text as well as a picture, ⌘V pastes the text; save the
picture and choose it with the button instead. Each shows as a thumbnail in the message box until you send it, with
a button that removes it. PNG, JPEG, GIF and WebP images go as they are, up to
10 MiB each; another image the app can read, such as a TIFF, goes as PNG. A
message still needs text, and **Send** waits while images are being added or
an earlier message's images are still going up, in any pane showing that
conversation. Images go up first and the message then names them,
so a message whose images could not all go up shows **Not sent**, and nothing
reaches the author. In the thread, a message shows its images as thumbnails;
choose one to see it over the whole window, and click or press Esc to close it.
A long thread shows its newest images; an older one shows **Show image**, and an
image that could not be read shows **Try again**.
The author gets each image as a file it can open. Images need an Agent Interface Core
that keeps them; an earlier one says so when you send.

When Agent Interface Core has no record of the item, the thread shows only
the messages sent from this pane, and if delivery is uncertain the message
says so. Check with the author before sending it again. Delivered or queued
does not mean the author has read it. Sent one-way messages that Agent
Interface Core does not keep still disappear when you close the pane or quit
the app. A message never changes the authored record.

**Local draft recovery** saves your in-progress text in three places. Those are
the chat box beside Documents, Sheets, Code and videos and in a recorded conversation
opened from Interactions, Decision notes (preserving wording-changed checks without saving
question text or unsubmitted option choices that have no note), and live
Connection **Ask to revise** notes. Setup briefs, secrets, tokens, sign-in or
join codes, account and Git identities, one-line fields, terminals, and browser
pages do not opt in and are never saved as drafts. An **Ask to revise** note is
saved with the ID of the connection it belongs to, so it can be restored; what
you type in the Connect field is not saved.

Drafts are kept only on this computer, in one private (`0600`) file per profile
beside the app settings, and are never synced or sent to Agent Interface Core.
They save shortly after you pause typing (about 400 ms) and when you close a
pane, tab, or window, or quit the app. Characters typed in the split second
before a sudden crash or power loss may not have been written yet. If the drafts
can't be saved when you quit, the app asks before it closes. Two copies of the
app keep each other's drafts, and if you edit the same one in both, the last
edit saved is kept. Only the
current text and minimal recovery details are stored, with no edit history. A
draft clears only when Agent Interface Core confirms your message was stored
for that edit (newer edits are kept), when you clear or discard it, or when what
it was for is settled: a Decision that closed without your answer, or a message
you passed through or declined after writing an **Ask to revise** note.

Reopening an item on a newer revision shows which revision your draft was
written against instead of silently switching it. Attached images are never
copied into drafts. Only their file names (such as `chart.png` or `pasted
image`, never full paths or image bytes) are saved locally so a restored draft
can name which images were dropped and need to be attached again. A plaintext
password or secret pasted into a chat or note field is treated as ordinary text
and stays saved in your local draft until you send or clear it.

In a discussion, pressing Send takes your message out of the field at once,
also in other panes on the same item, and keeps it on this computer until it is
sent. If the app quits before that, or you close the pane while the message
still waits for Agent Interface Core to answer, it comes back marked
**Not sent** and never goes out on its own: use **Retry**, **Edit** or
**Discard**. If it had pictures there is no Retry: use Edit and attach them
again. A message already on its way, with its pictures, is still sent after you
close the pane. If it is refused then, every open pane on the item says so, and
one that was sent again from another pane goes from all of them.

If a send's outcome was not confirmed, it survives closing the pane or
restarting the app under its original request ID marked **May have been sent**,
replaying the exact same message and target when you retry (including
option-only answers that were part of the same unconfirmed Decision batch).
Editing an unconfirmed message starts a new request ID and warns that the
earlier attempt may have arrived. After seven days, or if the profile was
reinstalled or moved to another machine, direct retry is disabled. Check the
conversation near the send time, individual decision history, or connection
history, then decide whether to edit and send again or discard.

Responses, skills, policies and decisions have no conversation.

Opening a document loads that exact revision. Its bar says when that revision
was kept; choose it for **Versions**, the document's revisions newest first,
each with when it was kept and who wrote it, the one shown checked, and
**Older versions** for more. Choose one to read it. When the document's
history cannot be read, the bar shows older and newer arrows (`< rev #N >`)
instead, until the document is opened again or read again. While it is open
and in view, the
app checks every three seconds whether a newer revision is published, reading
only revision metadata; over an earlier revision the bar shows **Show the
newest**, which opens the newest revision known in one step. A document with
more than one heading besides its title has **Headings** in its bar, listing
them, each set in by its level; choose one to go to it in the page. Command-F
(Control-Shift-F on Linux) finds text in the page: it starts at what is selected in
it, or else at the top, and capitals make no difference. Enter or Down goes to the
next place and Shift-Enter or Up to the one before, past the end on at the top. Text
inside a part that is folded away is not found. Escape closes the find bar and leaves
the place selected. The bar's
**More** menu (**⋯**) pins or unpins the document, shows **More from** its
author, archives it (back to the list, with **Undo**) or restores it once
archived, and **Read it again** rereads the revision, its correction
information and any local Git figures. **Save as a file** in the **Share**
menu saves the revision as one HTML file, its pictures written in; when it
can't, the bar says so beside **Share**. In a pane narrower than 900 points the
bar has no room for when the revision was kept: **Versions** is then the first
choice in **More**, with that time beside it. While a menu of the bar is open,
Escape closes it, the key that finds text opens the find bar in its place, and other
keys wait.
An update never silently replaces the revision being read. Documents remain
stored across agent restarts and ordinary record retention. A pane keeps the
open document, its scroll and its inline controls while you switch to another
tab or workspace and back, as it does when the window is hidden, minimised or
covered; closing the document resets them. A document's conversation opens or
stays closed as you last left it, in every revision and pane of that document.

Publish from an agent's configured Agent Interface Core environment:

```sh
agent-interface documents publish --file explanation.html --title "Explanation" \
  --summary "How a message waits for an agent and what holds it."
agent-interface documents publish --file revised.html --title "Explanation" --supersedes 7
```

A summary is one line of at most 280 characters; a correction without one
keeps the summary it had.

To show collapsible JSON, put the JSON text inside a tagged `pre` element.
Escape literal `&` and `<` in the HTML as `&amp;` and `&lt;`.

```html
<pre data-agent-interface-json="1">{"name": "app", "items": [1, 2, 3]}</pre>
```

The reader renders tagged JSON blocks lazily as you scroll near them, opening
the first two levels and showing item counts, with no per-page block count
limit. Select a summary to expand or collapse it. Other HTML viewers display
the plain JSON. Keep each block within 1 MiB and use text only. Invalid blocks
stay as authored, and blocks that hit a per-figure size or time guard keep
their original text with a short inline note explaining why.

Documents can also embed read-only Git diffs and code excerpts resolved lazily
as you scroll near them from local, non-partial SHA-1 Git checkouts with a
matching GitHub `origin` remote and the named commits available, starting with
saved workspace folders and then agent folders (up to 64 candidate folders),
with no per-page pointer count limit and per-figure guards of up to 100
optional path filters per diff, 4 MiB output per Git command, 20,000 rendered
rows, and 32 MiB rendered view HTML:

```html
<figure data-agent-interface-diff="1" data-repo="owner/name"
        data-base="<40 hex>" data-head="<40 hex>" data-paths='["src/a.rs"]'>
  <figcaption>optional caption</figcaption>
</figure>
<figure data-agent-interface-code="1" data-repo="owner/name"
        data-commit="<40 hex>" data-path="src/a.rs" data-lines="40-58"></figure>
```

Diffs require Git 2.41 or later and code excerpts Git 2.31 or later. After new
commits arrive, **Read it again** in the reader's **More** menu reads them from
Git again.
Unresolved or partial-clone figures stay as authored with no note added.
Figures that hit a per-figure resource or time limit keep their original
fallback with a short inline note explaining why. Documents kept from a peer's
share still render tagged JSON lazily while leaving Git figures untouched
without reading local checkouts.

A Document can also show a published video as a card with its still, title,
length and an **Open** button. Publish the video first and name the `video_id`
that `videos publish --json` returns:

```html
<figure data-agent-interface-video="1" data-video="VIDEO_ID">
  <figcaption>optional caption</figcaption>
</figure>
```

**Open** shows the video, paused, in the Document's place. **Document** in the bar
or Escape goes back to where you were. Each card shows and opens the version
that was the newest when that card appeared. If the card says that the
video can't be reached right now, **Read it again** in the **More** menu or opening
the Document again tries once more. A Document kept from a peer's share says that
its video stayed there. What playing needs on Linux is under [Videos](#videos).

An Agent Interface Core that can't provide Documents shows an explicit error. Rich HTML renders inside the app
on macOS and Linux, including Windows through WSLg. Linux uses WebKitGTK 4.1
and X11 (XWayland on Wayland desktops and WSLg).
Images, audio and video published as named assets show in place. Audio and
video pause when you leave the Document's tab. When Agent
Interface Core can stream Documents, they open at any size. The exceptions are
a Document kept from a peer's share and every Document on a Core that does not
stream Documents: those open up to 32 MiB of HTML, inline assets included, and
56 MiB with named assets. A larger one is still listed, and opening it says to
update the app.
A file you add with **Add document…** can be up to 32 MiB.

A streamed Document can also name large files that stay on an agent's machine,
such as a recording. Each shows as one line with its name and size, and does
not play in the page. When the file can't be had, the line says why: it was
not found, its machine is offline, it changed since publication, access to it
was revoked, or its kind is not supported.

Network
requests, external resources, new windows, downloads and host-command access
are disabled. Native terminal rendering is unchanged.

Documents follow the app’s active light or dark theme. The reader supplies text,
surface, link and control colours. Translucent backgrounds keep their opacity
when the theme changes, including over photos and charts. Coloured text that would be hard to read on its
background is made lighter or darker until it reads. Pictures and code blocks stay within the page's width, and
code and table cells get some space around their text unless the document sets its own. Authored layout, images, SVG and canvas remain
intact; graphics should provide readable contrast in both themes. Stored HTML is unchanged. For themed graphics and standalone exports,
consume these host CSS variables with fallback colours:
`--ai-background`, `--ai-surface`, `--ai-text`, `--ai-muted`, `--ai-accent` and
`--ai-line`. Do not redefine the host variables or force a fixed theme with
important colour overrides. Keep text selectable. For example:

```html
<!doctype html>
<style>
  body { padding: 24px; }
  body { color: var(--ai-text, #17202a); background: var(--ai-background, #fff); }
  button { color: var(--ai-text, #17202a); background: var(--ai-surface, #f4f6f8); }
</style>
<h1>Architecture report</h1>
<button onclick="this.textContent = 'Details opened'">Show details</button>
```

## Choose and recover a library

Omit `--data-dir` to use the library named by `AGENT_INTERFACE_DATA_DIR`,
then any earlier library kept via **Open library in place**.
The default folder is `$XDG_DATA_HOME/agent-interface`, or
`~/.local/share/agent-interface` when `XDG_DATA_HOME` is unset.
On first launch, an absent library is created with one empty workspace. Add a
tab and choose **terminal** or pick a tmux session to start working; no other
setup is required. Existing libraries are opened without
initialization or repair. An unreadable or invalid library shows an error and
can be replaced through **Open Library…**. Keep its database and journal files
for recovery; the app never overwrites them with an empty arrangement.
`--help` and `--version` work without a display or tmux.

## Linux keyboard shortcuts

Linux uses the same commands and shortcut editor, with these defaults. Ordinary
Control keys such as Ctrl-C, Ctrl-D and Ctrl-R still reach the terminal.

| Command | Linux default |
|---|---|
| New tab | Ctrl+Shift+T |
| Split right / below | Ctrl+Shift+D / Ctrl+Shift+E |
| Attach session | Ctrl+Shift+A |
| Rename tab | Ctrl+Shift+R |
| Previous / next pane | Ctrl+Shift+[ / Ctrl+Shift+] |
| Previous / next tab | Ctrl+Page Up / Ctrl+Page Down |
| Expand or restore pane | Ctrl+Shift+Enter |
| New / rename workspace | Ctrl+Alt+Shift+N / Ctrl+Alt+Shift+R |
| Previous / next workspace | Ctrl+Shift+Page Up / Ctrl+Shift+Page Down |
| Focus panel / Jump | Ctrl+Shift+B / Ctrl+Shift+K |
| Find text in a terminal, a Document or a file in Code | Ctrl+Shift+F |
| Select tab / workspace 1–9 | Alt+1–9 / Ctrl+Alt+1–9 |
| Copy / paste | Ctrl+Shift+C / Ctrl+Shift+V, or Ctrl+Insert / Shift+Insert |
| Close pane / close tab | Ctrl+Shift+W / Ctrl+Alt+Shift+W |
| Detach pane contents | Ctrl+Shift+X |
| New window | Ctrl+Shift+N |
| Open library / Settings / Quit | Ctrl+Shift+O / Ctrl+, / Ctrl+Shift+Q |

The defaults avoid Super keys and Ctrl+Alt+arrow keys commonly used by the desktop.
A customized desktop may reserve other combinations; use Settings to change the
configurable commands. Saved shortcut strings keep their literal meaning:
`cmd` means Command on macOS and Super on Linux. macOS defaults are unchanged.

## Plans

**Plans**, in the status row, shows the plans agents publish to Agent Interface Core, one
per agent: the directions it is heading in, the work in each and the steps of
that work, in the order it means to take them. A plan is an order, not a
schedule: it has no dates. Agents keep their plans current. While shown,
Plans refreshes when Core reports a change and checks again every minute.
Without the change stream, it checks every 20 seconds. A swarm works on
one task of the agent that started it, so its agents have no plan here.

Agents are grouped by how they are, each group on its own card:

- **Needs you**: the agent waits on a decision from you, or for you in its
  terminal. **Decide** opens the decision.
- **Working**: it is working now.
- **Waiting**: it waits on other work, or on its own runs. Choose the
  **Waits on** line to go to that work. If an agent's name ends in an
  ellipsis, rest the pointer on it to see the full name.
- **Idle**: it is running and not working.
- **Stopped**: it is not running, or is no longer registered. The row says
  for how long, and **Resume** starts an offline agent again in its last
  session. How that went stands above the plans, one line for each agent, as in
  **Team**.
- **State not known**: the app cannot say how it is. When that is because of the
  agent's machine, the row says why: the machine is out of reach, or has not
  reported the agent yet.

Each row shows the agent's name and the work it is on. Under the work is the
step it is on (**Now** while it works, **Next** while it does not) or what
it waits on, in the agent's own words; long
text wraps instead of being cut. At the end is a track of its current
direction. Finished work is left of the line they all share, what is on now
sits on it, and what comes next is on the right. A track shows the last nine
finished; its line runs on where there are more. Rest the pointer on a mark
for its title, or click it to open the agent there. In a narrow view the first
line holds the agent's name with its button, the work and how long the agent has
been stopped stand under that, and there is no track.

Choose a row to open the agent in its place, and again to close it. First is
**Where this is going, and why**, the agent's explanation of the whole plan.
Then its current direction, with how much of it is done: finished work folded
into one line, then the rest, each with how many of its steps are done, and
the steps of the item it is on. Choose another item to see its steps. Choose
the direction's title, the open item or a step with an arrow beside it to
read what the agent wrote: what it is for, why it is needed, what waits on it,
what it produced and its references. One is open at a time. What it produced
is shown as small chips that say what each is (**Document**, **Sheet**,
**Response**, **Issue**, **Pull request**); choosing one opens its record or
its page on GitHub, and a link no longer found says so.

Below the work, **more directions** lists the agent's other open directions
and **finished directions** those it closed; choose one to see its work.
**Older** reads further back. A link to work under an older finished
direction reads back through up to 20 more pages of finished directions until
it finds it, and says so if it is no longer in the plan, was not found in
those pages while older ones remain, or could not be read.

On the keyboard, the arrow keys move through everything shown and **Enter**
does what a click does. **Esc** puts away the explanation you are reading,
then closes the agent, then the view.

To see what one agent is on without opening Plans, rest the pointer on its
name in the panel or in its pane's header. A card shows its direction, work
and step, how much of each is done, and what follows. For a swarm's agent it
shows what the agent is for and how it is, and nothing of a plan.

## Interactions

**Interactions**, in the status row, shows how
agents and you have exchanged messages. The time window at the top is **Last hour**, **7 hours**, **24
hours** or **Custom…**, a start and end in local time; hover it for the
exact span. The list shows each
agent's sent and received counts, messages not delivered and retained
activity; choose an agent to see its messages under hour headings, each marked
with its direction and the other party, and the start of its text wherever
there is room. A row's mark is what Agent Interface Core recorded: ✓
delivered, ✓✓ acknowledged, a warning for not delivered; other states are
said in words, and no read receipt is assumed. With an agent open, **Both**, **Sent**
and **Received** filter by direction, and **Anyone** opens the counterparty
menu, which narrows the list to one other party; the chosen one stays shown,
even in a time window without its messages, until you clear it with **×**. Two kinds of row gather messages. Two or more
messages in a row with you, with one agent or with the members of one running
swarm, close together in time, show as a group; a swarm's group names the
swarm and its messages name each member. Choose **Expand** to list its messages and **Collapse** to fold them
again. A group can contain messages from different hours. A message, or
several in a row, from one recorded conversation about a message shows as a
conversation row, **Your conversation about …**; choosing it opens that
conversation in the panel when the message it is about is still available and
Agent Interface Core supports discussing it. Choose a message to read it. When the list stays visible, choose the row
again to close it; when the message fills the view, choose **Messages** to
return. An open message shows its time to the second (hover it for the date),
who wrote to whom, its recorded links, its whole retained text and its
delivery steps (hover one for its exact time); **Details** adds the record's
exact facts. For a message with another agent, choose that agent's name to
show its messages in the same time window; the way back, named for the agent
you came from, then leads the bar over the messages, or the toolbar when
narrower. A message's links open what they name; a link to a progress
report, or to a conversation about a report or a plan, which Agent Interface Core
no longer keeps, shows as a plain label. New messages wait behind **↑ N new** (hover it for since when) until you choose it,
so the list does not move while you read. Delivery and state updates for the
messages shown refresh on their own when no new messages arrive; otherwise
they wait with them. States shown along the timeline are what was observed: a
stretch with missing coverage is marked as such and never shown as idle, and a
quiet stretch does not mean the agent was inactive.

Wide enough, the quick view puts the agents,
the chosen agent's messages and the open message side by side. **Find an
agent** searches the agents, those that need you first, then those
working, then the rest by when they last spoke. Each shows its state, a
warning when a message of its was not delivered (hover it for how many) and
when it last spoke, and the first opens by itself.
The messages keep their groups and the timeline, with a chevron in place of
**Expand** and **Collapse** in a narrow column, and a row keeps the start of
its text wherever the column leaves room for it.
A chosen message opens in the third column, and a recorded conversation
opens in its place. In a narrow frame the agents step aside while a
message is open. Escape closes the open message, then the view. Narrower
still, the agents and one agent's messages take turns.

## Reviews

**Reviews**, in the status row, lists the independent reviews that Agent
Interface Core keeps for the profile, newest first. It is there only when your
version of Agent Interface Core keeps reviews. Each row shows the repository,
how the review stands, when it was asked for, the commits, who asked and which
CLI and model they requested. The requested reasoning effort, if specified,
appears only in the open review. These settings don't prove what the
reviewer used.
**Show older** adds the next ones.

Only a completed review with an explicit approval that Core could read says
**Approved**, with the number of findings if it has any.

| It reads | What it means |
| --- | --- |
| **Changes requested** | The reviewer wants changes first |
| **Completed, its answer could not be read** | Core kept the reviewer's last message. Open the review to read the full answer and any explanation from Core. |
| **Completed, no verdict** | It ran to its end without a verdict, which is not an approval: read its summary |
| **Queued**, **Running** | It has not ended |
| **Failed** | It ended with an error, which the open review gives |
| **Stopped** | Someone stopped it |
| **Lost, its end was not recorded** | It ended without Agent Interface Core recording how |

Open a review to read its summary, each finding with its severity and place
in the code, the instructions, the review policy version and token usage.
**Tests and types** says **Told not to run them** for a static review
(Core instructs the reviewer to skip tests and type checks, though it
doesn't enforce that) and **Allowed** for a review started with
Development Access.

When Core could not read the result, **Answer** shows the reviewer's message
as plain text. You can select and copy it exactly as written. Read it for
any findings. There is no separate count or list in this case.

To stop a queued or running review, open it, choose **Stop**, then **Stop
review**; **Keep** leaves it running. If Agent Interface Core refuses, or no
answer confirms the stop, the review says so. Escape goes back to the list,
then closes the view.

The list follows changes by itself while shown. When it cannot be read, it says
so, keeps what it read before and offers **Try again**. Reviews are started by
agents or from the command line, not here.

## Sheets

Use Sheets for research comparisons, budgets, opportunity trackers and test results.
Agents create and update the workbooks through Agent Interface Core. In the app, readers
inspect the results and send feedback. Documents hold the longer explanation,
Plans record progress, and Responses answer specific questions; link to the
workbook from those artifacts so readers can inspect the underlying data.

Choose **sheets** under **VIEWS** in an empty pane, then a workbook, then a tab. The workspace's
profile must be one that Agent Interface Core serves. While the list is shown, a
workbook an agent creates or changes appears within a few seconds. Pinned
workbooks show as cards with their first rows; the rest are lines grouped by
day, with the same column, search and sort as Documents, and a sort by most
rows. A workbook's description, when its author gave one, shows on its line;
the search finds it and its tab names too, and the tip on its time gives its
rows and tabs and, on a card, its description. Pins work as they do for Documents, except that a pinned
workbook Agent Interface Core no longer lists is only hidden. Archiving a
workbook asks first; it keeps every row and its history, agents can still write
to it, and **Archived** restores it.
The grid is read-only and spans the pane. Each column shows its name from the
tab's header row with its letter, or its letter alone; columns of short values
are as wide as they need, columns of sentences share the rest and wrap to three
lines. Select a cell, then drag, Shift-click or Shift-arrow to select a
range. Click a column's name or a row number to select that column or row on the
displayed page, and Shift-click another to select several. Arrow keys and Tab move the selection.
**⌘C** (Ctrl+C on Linux) copies the selection as tab-separated rows, and
double-clicking a cell copies its value; **Copied** shows briefly under the grid.
While more than one cell is selected and the conversation is closed, a pill
over the foot of the grid names the range, with **Copy**, **Ask**, which opens
the conversation about those cells, and a button that clears the selection.
The workbook's tabs sit under the grid. Row and column paging keep large
workbooks bounded: when a tab has more rows or columns than one page, the rows
and columns shown and the arrows to the others sit beside the tabs; labels
retain canonical A1 coordinates under saved views.
Reading the newest revision of a workbook you opened before, a tab that fits
on one page is compared with the newest earlier revision you opened: a mark
beside each changed cell says in its tip what it said before, a moved row has
one by its number, another tab found changed has a dot, and **N changed** in
the bar goes to each changed row in turn. Nothing is marked when you opened no
earlier revision, it cannot be read, or the tab is larger than one page.

The workbook's conversation with its author sits on the right, as it does
beside a document. Open it, write your message and press Enter.
The composer shows the cells it refers to, such as `Runs!C4`. Each message includes the
displayed revision and selected cells, up to 100: with more selected, the
message box says so and sends nothing until you select fewer. Without a
selection it refers to the whole workbook revision. The thread is the one
Agent Interface Core keeps for the workbook, with the author's replies, as
beside a document. Until Core's first read of it returns, Enter sends
nothing and keeps the draft; press it again once the thread shows.
A draft written on an earlier revision still names that revision. Click the cells named on a message you sent, such as
`Runs!C4`, to select them again. Under a reply that published a revision,
**Changed** lists the cells it changed, when Agent Interface Core could work
them out; click one to select those cells. Either opens their tab when another is shown,
at its first page, and finds only cells on the shown page; cells a sort has moved
apart select only the first one named. Closing the conversation keeps
the draft. Send or clear the draft before changing the workbook, revision, tab
or page. Feedback an earlier version of the app sent without learning its
outcome holds them too, and leaving the view, until it is retried.
Leaving the view with a draft, or a message not yet delivered, in any
workbook's conversation warns once; leave again to close the view.
In a workbook, Escape closes an open **Share**, **Versions** or **More**
menu, or the archive question, first, then goes back to the list.
Feedback an earlier version of the app sent without learning its outcome
shows in the thread; **Retry the same request** finishes it once, as
feedback, without creating another message. A message that was not sent
offers **Edit**, so you can resend it with the current selection. Each
workbook keeps its own conversation. Delivery status does not mean the agent
has answered.

The bar says when the revision being read was made; choose it for
**Versions**, the workbook's revisions newest first, each with when it was
made and who made it, the one shown checked, and **Older versions** for more.
Choose one to read it at the same tab. When the workbook's history cannot be
read, the bar shows arrows instead until the workbook is opened again or read
again: the older one steps back one revision, the newer one opens the latest. **Show the newest** on
an earlier revision, or **Read it again**, loads the latest revision.

The bar's **More** menu (**⋯**) pins or unpins the workbook, copies the tab,
shows **More from** its writer, reads it again, and archives it (it asks
first, then goes back to the list) or restores it once archived; in a pane
narrower than 900 points **Versions** is its first choice. **Copy the whole
tab** copies every cell of the tab as tab-separated text; when the tab is
larger than one page it says **Copy the shown cells** and copies those.
⌘C (Ctrl-C on Linux) copies the selected cells, and a double-click one
cell. Text values that could
be interpreted as formulas receive a leading apostrophe for pasting into a spreadsheet;
numeric values are preserved. **Save as** in the **Share** menu saves the
displayed revision as XLSX, CSV, TSV or JSON. JSON/XLSX preserve supported
workbook features, while CSV/TSV save one tab as values only. Read any
warnings it reports. This is not a claim of full
Excel or Google Sheets compatibility. Cell editing, workbook creation and import
are managed by agents, with no editing controls in this view.

## Code

Choose **code** under **VIEWS** in an empty pane, or switch to **Code** in the
workspace bar beside Documents and Sheets, to see the Git repositories checked
out for this profile's local agents and your open workspace panes.

Repositories that share one Git directory appear once across all their
worktrees, grouped by the day they were last worked on (the newer of the latest
commit and changed files on disk). Each row shows the repository name, up to
two worktrees currently being changed (those with changes from their base
worked on within the last 14 days) with their `+` and `−` line counts (only the
newest one in a pane narrower than 1,100 points), the newest commit subject (or
any read error in place), the local agents
working there, and when it last changed. A swarm's work counts for the agent that
started the swarm, under that agent's name, and its worktree is not among the two:
find it under **Worktrees** once the repository is open. Use the left column (or the bar's
search and choices menu in a narrow pane) to search by repository, worktree,
agent or commit subject, filter to **All repositories**, **Being changed** (marked
with a dot whenever any worktree is being changed), **Not saved** (there while you
have unsaved changes or kept texts), or a single agent under
**Agents** (which shows the working symbol in place of the time while that
agent is running). Press `/` to focus search, up and down arrows to move
through the list, and Escape to close an open menu or leave the view.

The last-known list is kept in `code.json` beside your settings so reopening
Code draws right away before Git runs; a worktree is marked as being changed
once its changes have been read, never with zeros in the meantime. Code checks
again when shown or woken,
and when an agent's folder changes—never on a background timer. A terminal that
moves to another folder is seen the next time Code is shown. A second pane
joins a scan that is already running when it brings no new folders (with new
folders, a new scan replaces it); once a scan finishes, unchanged repositories
start no Git and a worktree is read again only when its last read is older than
30 seconds, while a repository with new commits, branches or worktrees is read
again at once.

Click a repository row (or press **Enter** on the selected row) to open its
last opened worktree in this pane, or the worktree with the newest work. A
swarm's worktree opens this way only if it was the last one open or the
repository has no other. Click a worktree tag to open that worktree directly.
Repositories with no readable worktrees stay plain. Inside an open repository,
the top bar shows **Code** to return to the list (along with **Escape**), the
repository name, and the active worktree. In a pane narrower than 900 points it
shows only one of the two: the active worktree, or the repository name if there is
no other worktree or no file is open. The files column switches between
**Changed** (flat list of modified, added, deleted and renamed files with `+`
and `−` counts; dimmed when a worktree has no changes) and **All files** (folder
tree with change dots and `M`/`A`/`D`/`R` badges). When a repository has more
than one worktree, **Worktrees** appears at the foot of the column (up to five
rows visible before scrolling) so you can switch between worktrees while each
remembers its mode, file, line, and open folders.

**Hide the files**, a button at the end of the top bar, puts the files column away, so
that the code has the whole pane, and **Show the files** brings it back where it was.
While it is away the bar names the open file; rest the pointer on the name for its
whole path. Click it to go to another of the changed files. If the repository has other
worktrees, the name of the open one is such a menu too. The column stays away for every
repository you open in that pane, but is there as long as no file is open, so that you
can choose one.

In a pane narrower than 900 points the files column is away from the start. **Show the
files** lays it over the code, which stays where it is, and it goes again when you
choose a file, press **Escape**, click on the code beside it or use **Hide the
files**. What you chose for a wide pane counts again once the pane is wide.

Beside the files column, Code shows the chosen file in colour,
with its changes marked. Under **Changed** you see only what changed and a few
lines around it, with the lines taken out. Click a row that stands for hidden
lines to open it. **All files** shows the whole file. The lines of Markdown and
plain text wrap to the width of the pane; long lines of code go on past its
edge. **Wrap lines** in the **…** menu at the end of the top bar changes that for
the open file and all others of its kind, either Markdown and plain text or
everything else, until you close the pane. What you read stays at the top. Escape
closes the menu.

The two arrows in the top bar go to the change before and the next one, as
**Shift+F7** and **F7** do, and past the first or the last one to the changed file
before or the next. They also lead on from a file that has not
changed, or whose changes were taken back while you read it, and with no file open
to the last or the first changed file. The arrows are there while the worktree has
changes. Under **Changed** a row below the last change names the next file; click
it to go there.

After a click on a file or on an arrow in the bar the keyboard is in the text: the
arrow keys, **Page Up**, **Page Down** and **Space** scroll, the left and right
ones along a long line of code, and Cmd+A and Cmd+C (Ctrl on Linux) select all of
it and copy. Code
keeps your place across refreshes and worktree switches, and refreshes quietly
when new changes arrive or you click the open file again. It follows the open
worktree by itself: while an agent writes, the open file, its marks, the changed
files with their counts and the tree under **All files** stay up to date. On
macOS, what a program writes to a file it keeps open may show only once the
program closes it, or when you come back to Code after half a minute or more.
The rows you look at in the files column stay where they are when files come and
go above them; at the very top of the column you see new ones come in.

Command-F (Control-Shift-F on Linux) finds text in the open file, with what you have not
saved. It starts at what is selected, else at the caret while you type in the file, or at
the first line you see. Capitals make no difference. Enter or Down goes to the next place and Shift-Enter or Up
to the one before, past the end on at the top. Under **Changed** hidden lines open where
the text stands in them; lines that were taken out are not searched. Escape closes the
bar and leaves the place selected.

To type in the file, click in the text or press **Enter**. A caret shows where, and
the keys are now those of an editor: the arrows, **Home** and **End** move the caret,
with Shift they select, and with Option (Ctrl on Linux) the left and right ones go by
words. **Tab** and **Shift+Tab** indent lines, and brackets and quotes are closed for
you. Cmd+Z takes back what you did and Shift+Cmd+Z does it again (Ctrl on Linux).
**Escape** puts the caret away, and the keys scroll again.

Some keys are for whole lines, for all that are selected or the one with the caret:
Cmd+/ (Ctrl+/ on Linux) makes comments of them or takes that back, Option+Up and
Option+Down (Alt on Linux) move them, and with Shift a copy goes above or below. With
nothing selected, Cmd+X (Ctrl+X on Linux) cuts the line, and when you paste it, it
goes in above the line with the caret.

A file that is empty says so. Click there or press **Enter** to type in it.

To take one change back, rest the pointer on it under **Changed** and click **Undo
change** at its right edge. The lines are then as they were before, and the file has
unsaved changes: save it, or take this back with Cmd+Z (Ctrl+Z on Linux). **F7** goes
on to the change that comes next. The button is not there in a new file, as nothing
was there before.

Save with Cmd+S (Ctrl+S on Linux). Nothing is written to the file before that. A file
with unsaved changes has a dot beside it in the files column. You can open another
file, close the pane or quit: what you typed is kept, and it is there again, with the
text at the place where you typed last, when you next open the file. That holds also
after a crash, but for the last few seconds of it. Undo goes back only as far as the
app was started. One pane at a time can have unsaved changes in a file. In another one
that shows it, **Bring them here** below the text takes them over.

An agent can write a file while you type in it. Without unsaved changes its text comes
into the view as in any other file. With some, nothing of either is written over, and
a line below the text asks what is to happen: **Keep mine** goes on with yours, and
your next save puts it in the place of the other, while **Use the new text** shows the
one on the disk and keeps yours for 30 days. If the file was deleted meanwhile, **Save it
again** makes a new one with your text. It never takes the place of anything that is
there by then, and nobody else can read it until you change that. You can also copy your
text or discard it. If a file cannot be saved, the line says why, and **Try again** saves
it once the reason is gone. A text over 16 MB is not saved, as Code could not open it
again: the line says how much has to go.

To ask an agent about the code, select some of it, or click the number of a line or
drag over several, and press Cmd+L (Ctrl+L on Linux), or choose **Chat** at the end of
the top bar. The chat opens beside the code, or over it in a pane narrower than 500
points. What your message is about stands above the message box: "render.rs, lines
40–52", or "render.rs, old lines 40–52" for lines that were taken out. With nothing
selected it is about the file. It stays so when you select something else, until you
press Cmd+L again. Write your question and press Enter. **Escape** closes the chat, and
the keys are in the code again. Where the chat lies over the code, the arrows, the files
button and the menus of the top bar close it too, so that you see what they do.

What a message was about stands above it in the chat. Click that to go back there: the
file opens at the first of the lines, also where they are folded away. Old lines are shown
where they were taken out, or where they are back, as long as the file is still compared
with the same commit; otherwise the file opens at its top. The numbers are those from when
you asked, so once the file has changed other text can stand there. Where the chat lies
over the code, it closes for this.

Under an answer, **Changed** names the files that the agent says it changed, up to 12 of
them. Click one to open it at its first change; one that is open already stays where it is.

The agent reads the file on the disk. While it has unsaved changes, line 40 can be
another line there, so your message is about the file only, and **Save** above the
message box saves it and points at the lines. Old lines need no save.

Each worktree has its own chat. Agent Interface Core says who is asked: an agent that
works in the worktree, the coordinator of its swarm or the main agent. If it names
nobody, choose one above the message box. To ask another agent of the worktree, click the
name at the top of the chat and choose one there too: this message and the next ones go
to that agent. After a restart of the app this still holds for a message you have not
sent, and else the one that Agent Interface Core names is asked again.

What you write is kept while Agent Interface Core does not answer, and can be sent once
it does. Your messages carry the path, the line numbers and the commit, and Agent
Interface Core is told the worktree's folder and branch, and once Git no longer has the
worktree, that it is gone. The text of a file is never sent. Where Agent Interface Core on
this computer cannot keep such chats yet, there is no **Chat**.

**Not saved**, in the list of repositories below **Being changed**, leads to all of
this. It is there as long as something is in it. Click a file under **Unsaved
changes** to go on with it. Under **Kept for 30 days** are the texts you gave up, each
with the day until which it stays. What another program wrote into a file at the
moment you saved it is there too, and a line below the text says so. Copy one with
**Copy text**, or **Delete** it before that day. Unsaved text of a worktree that is no
longer there can be copied and deleted in the same way.

Empty, deleted,
missing, binary, oversized, submodule, and symlinked files, and those that are
not UTF-8 text, show a clear notice instead of a blank page. Code never follows
symlinks, and all it writes to your repositories are the files you save. Returning to the list keeps your
search, filter, sort order, and scroll position, and switching to another
section and back keeps the repository open.

## Videos

Choose **videos** under **VIEWS** in an empty pane, or switch to **Videos** in the
workspace bar, to see the videos this profile's agents have published, the latest
version of each, grouped by day. A card shows the video's still with its length, its
title, who made it and when. In the left column (or the bar's search and choices
menu in a narrow pane) search by title, or choose one agent under **Made by**. The
button in the bar orders the list by newest, oldest or title. Press `/` to focus the
search and the arrow keys to move over the cards. A video published while you look at
the list appears in it by itself. If you have scrolled down, nothing moves until you
are back at the top.

When you switch to another section and return to **Videos**, the list keeps
its order and clears the search and author filter.

Click a card, or press Enter on the chosen one, to play its video in the pane. The
controls are the system's own: play and pause, the place in the video, sound and full
screen. Escape leaves full screen first; another Escape, or **Videos** in the bar,
goes back to the list.

**Chat** at the right end of the bar, or **C**, opens a conversation about the video
with the agent that made it, beside the video or, in a narrow pane, over it. It works
as in a [Document](#documents) and goes on over all versions of the video. Each message
points at the moment at which you began to write, such as `0:09`, in the version that
was open, even if the video plays on. Press **×** beside it in the message box to
point at the version alone. Press the moment on a message to see it: that version
opens there, paused. A video opened from a Document has its own conversation; the
Document's is there again when you go back.

The bar also says when the version you are watching was published. Choose that for
**Versions**, all versions of the video, newest first, each with its time and who made
it; choose one to play it. A correction also stands in the chat as **Published rev 2**,
which opens it. When a newer version is published while you watch an older one, the
bar shows **Show the newest**. Nothing else changes until you choose it.

One video plays at a time: opening another one, also in another window, closes the
one before. If its chat is open, the chat stays and only the video stops. A video pauses when you go to another tab or minimise the window, and
stays paused until you play it again. While another window only covers it, it plays
on. Choosing another section of the pane closes it.

Playing needs an MP4 with H.264 (8-bit, 4:2:0). Agent Interface Core 0.6.0 and later
refuse any other file when an agent publishes it, and name a command that converts it.
For a video stored in another form before that, ask the agent that made it, if it is
still there, for such an MP4 in **Chat**. On Linux
playing also needs WebKitGTK 2.54.5 or later, which your distribution updates, and a
GStreamer decoder for H.264. There a video doesn't fill the screen, and it plays on in a
minimised window. When a video can't be played, for instance because the machine that
has it is offline, the pane says why.
