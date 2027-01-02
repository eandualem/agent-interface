# Design language

The native app's look is called **Quiet Instrument**: a calm, dark-first
workspace where the terminals are the focus, state is shown by shape before
colour, and the chrome stays out of the way. This page explains how the look
is built, where each part lives, and how to change it.

## Principles

Every view, new or changed, follows these. They come before any board or
token: where a drawing and a principle disagree, the principle wins.

1. **A view earns its place.** Each view answers a question someone opens it
   to ask, and shows the information and data that answer it. If nothing in a
   view would change what a person does next, the view, or that part of it,
   goes. Code is there to be read quickly and asked about, and a video to be
   watched: neither view grows into a full editor or a player for every
   format.
2. **The interface says little.** Nobody wants to read what a program put
   together. Words the app composes itself (captions, summaries, sentences
   built from counts, lists assembled from events) are cut to the minimum, and
   what they said is shown the most direct visual way instead: a shape, a
   position, a bar against a clock, a count beside an icon. A view never turns
   a stream of events into rows to read. No caption, placeholder, tooltip or
   empty state restates what is already on screen or teaches a gesture. What
   stays is what a person cannot see otherwise: an error, a refusal, when
   something happens, what a security choice allows, and that a step cannot
   be undone.
3. **What an agent wrote is content.** A response, a decision's explanation
   and background, an option's reasoning, a plan's words, a document: an agent
   wrote these for the person, so they are shown in full, wrapped and never
   cut once opened, however long. Trim interface words, never the agent's
   writing.
4. **Every relevant action stays reachable.** A design that does not draw an
   action or a piece of useful information has not removed it. When a view is
   redrawn, everything a person could do or learn there before is still
   there, in the place the new layout suggests (a row menu, a hover control,
   an opened row).
5. **No control without a purpose.** A button that does nothing useful where
   it sits is removed, not disabled or explained. A conversation button
   belongs only where there is a conversation to have about the thing shown:
   Documents, Sheets and the code of a worktree.
6. **One set of controls.** The same button kinds, menus, segments and rows
   everywhere (see [Components](#components)), the primary action first and
   the quiet ones after it. Red marks a problem or something that cannot be
   undone; it never sits on an ordinary action.
7. **A closed row says what is inside.** Anything that opens shows, while
   closed, a hint of what it holds (a count beside an icon, a progress
   track), so nobody opens a row to find nothing.
8. **Not overwhelming.** One level at a time: the list first, detail on
   request, in the same view. Ages are short (`4m`, `2h`, `3d`); exact times
   are on hover.
9. **Text a person reads can be selected and copied.** Words in a view
   (names, errors, notices, metadata) go through `views::selection` so a drag
   selects them and Command-C copies them. Inside a row that opens or acts on
   a click, the words use `row_text` and the click does nothing when the press
   was a selection drag (`dragged`), so selecting never opens the row.
10. **A field the person writes in grows with what they write.** One line
    while empty, then a line more for each line written, up to `writing_most`
    of the window or the room its owner has, whichever is less; past that its
    lines scroll. Every such field is the one growing `NameField`, never a
    copy in a view; fields that fill an editor stay as they are. Enter sends
    or saves what is written by a press alone: one still held, as from opening
    what the field is in, does nothing there. Choosing a row in the finder
    or the profile picker also takes a fresh press. Where Enter starts a line it repeats.

## Where the design lives

| What | File | Change it to… |
| --- | --- | --- |
| Every colour, size, radius, type style and timing | [`crates/app/assets/design/tokens.toml`](crates/app/assets/design/tokens.toml) | restyle the app without touching Rust |
| The bundled themes | [`crates/app/assets/themes/`](crates/app/assets/themes/) | change or add a shipped theme |
| The colours a theme leaves out, made from its own | `crates/app/src/desktop/themes/made.rs` | change a rule or add one for a new token |
| Theme files, the editor and VS Code import | `crates/app/src/desktop/themes.rs`, `crates/app/src/desktop/themes/vscode.rs`, `crates/app/src/desktop/theme_editor.rs` | change how themes are read |
| The typed loader and its checks | `crates/app/src/desktop/design.rs` | add a new token |
| Shared pieces (rows, buttons, keycaps, menus, agent symbols, view/card/conversation/interaction primitives…) | `crates/app/src/desktop/components.rs`, `crates/app/src/desktop/components/{views,cards,conversation,interactions,reveal,scrolls}.rs` | change how a component is built |
| The navigation panel | `crates/app/src/desktop/sidebar.rs`, `crates/app/src/desktop/sidebar/{agents,browser_rows,rail,sections}.rs` | rearrange the panel |
| Pane cards and headers; the empty pane's chooser | `crates/app/src/desktop/pane_cards.rs`; `crates/app/src/desktop/new_pane.rs`, `crates/app/src/desktop/new_pane/{catalog,render}.rs` | change the panes or what an empty pane offers |
| Content area, empty states, popover placement | `crates/app/src/desktop/frame.rs` | change empty states or where popovers open |
| The line above the panes while a profile's home is away | `crates/app/src/desktop/home_away.rs` | change what it says; the whole profile has one, and it never says when the profile is back |
| The status row | `crates/app/src/desktop/status.rs` | change the bottom row |
| Tab, workspace and icon menus | `crates/app/src/desktop/menus.rs` | change menus |
| Jump (Command-K) | `crates/app/src/desktop/jump.rs` | change search results |
| Settings, over the main window | `crates/app/src/desktop/settings_window.rs` | change Settings pages |
| The opening scene | `crates/app/src/desktop/onboarding/scene.rs` | change the first-run scene |
| Icons | `crates/app/assets/icons/`, listed in `crates/app/src/desktop/icons.rs` | add an icon |

**The rule:** views use tokens and components, never their own values. A
colour, pixel size, radius or font in a view is a bug: add or reuse a token
instead. The typed loader in `design.rs` checks that the bundled `tokens.toml`
is complete and well formed when first loaded, so a missing or misspelt token
panics on startup.

### Changing the look

1. Edit `tokens.toml`. Colours are `#rrggbb` or `#rrggbbaa`; sizes are pixels.
2. Run the app. `design.rs` validates `tokens.toml` on startup, and every window uses the new values.

### Adding a token

Add it to `tokens.toml` with a comment saying where it is used, add the field
to its group in `design.rs` (the `group!` lists are in the same order as the
file), then use it from a component or view.

### Adding a component

Write it in `components.rs` (or the matching
`components/{views,cards,conversation,interactions,reveal,scrolls}.rs` submodule) from
tokens only, document it in the table below, and use it from the views. Prefer
extending an existing component to drawing a similar one in a view.

## Window layout

```text
                             ╭──────────────────╮ ╭────────────────────────╮
    ● ● ●                    │ ▸ zsh  ~/project │ │ git  develop           │  controls row 28 (macOS)
    ┌──┐ Workspace     [◧]   │                  │ ╰────────────────────────╯  pane header 28
    └──┘ 3 tabs · Work       │   focused pane   │ ╭────────────────────────╮  pane gap 6
    1 native-app             │   (accent ring)  │ │ ⚙ builder     ▚▚  ⛉    │
    ⊼                    +   │                  │ │   dimmed when unfocused│
    2 roster       ●         ╰──────────────────╯ ╰────────────────────────╯
                              ● Active ┆ Decisions 1  Responses  Notes     ┆ Fleet › ┆ Access …  ≡   status 30, 8 up
    AGENTS      2 need you
    ! reviewer         ▤ 2          the status row sits under the panes only;
    ◔ builder     mini ▸ 1          the panel runs the full height of the window
   (◆ ★ ⌂)[+][≡]              switcher strip 40, 8 from the panel's foot
   panel 270 (drag 140–600), rail 68 when collapsed
```

- **Window**: `chrome`, fading `chrome_fade` toward `accent` at its foot,
  behind the panel, the panes and the status row.
- **Panel** (`sidebar.rs`): straight on the window, with no card, shadow or
  lines, the full height of the window from its left edge (the rail is
  inset `window_inset` from the window's left and foot), its sections `s8` in from its sides. Its hover
  and selection fills, and the status row's, are the text colour at `wash`
  and `wash_strong`, so they read on any theme's window. A strip for macOS's window controls (`controls_row`, the controls
  centred in it at `controls_row_y`; `s8` in full screen and on Linux), the workspace block (icon tile, name, tab count and
  profile, the collapse button; Command-K opens Jump under it), the tab list,
  the agents and connections
  sections (when the active workspace's profile has them, `s8` apart, the
  last `s8` above the switcher) and the workspace switcher: a strip (`slot_row`) straight on the panel, `s8` from the panel's foot and
  left edge, as wide as its slots up to the panel's width. Its workspaces
  scroll inside it, `slot_gap` apart, a `slot_dot` on each that needs the
  person; New workspace and Settings (a gear) stay at its end. Its right edge drags
  to resize.
- **Tabs** (`sidebar.rs`): each row is a picture of its tab's layout
  (`tab_mark_width` by `tab_mark_height`, cells `tab_cell_gap` apart and at
  least `tab_cell_least` thick), then its name, the needs-you mark when one
  of its agents waits on the person and, while the keys that pick a tab by
  number are held, those keys for the first nine. A cell is `attention`
  while its agent needs the person, `accent` while it works, and otherwise
  the text at `layout_agent` for an agent's pane, stopped or not, or
  `layout_pane` for any other, all from the profile's roster. Pinned tabs sit
  in a `well` that stays, shrinking to one row and scrolling only when the
  panel is too short for it; the rest scroll under it once twelve tabs are in
  sight, leaving at least three unpinned ones. **New tab** stays under them,
  dashed while its first pane is chosen; while the first unpinned tab that
  needs the person is scrolled away, a chevron and the needs-you mark at its
  end scroll it back into sight without choosing it. Dragging a tab among the
  pinned ones pins it, among the rest unpins it; while none is pinned, an
  empty well takes it, and while all are, an empty place under the well;
  neither shows for any other drag.
- **Agents** (`sidebar/agents.rs`): at most seven rows in sight, then the
  list scrolls. The heading says how many agents need the person, by their own
  state or with a held browser they ask to be taken over, each once; "all
  quiet" only when none does. In a narrow panel AGENTS gives way only to the
  "need you" count. Other summaries give way whole. During a note drag,
  DROP ON AN AGENT takes the heading alone, on up to two lines of `s12`
  within the same `s28`. An empty list is one muted line, "No active agents"; with agents
  offline it adds their number and is a row that opens Team, and in a narrow
  panel its words give way to the number. Each level of the tree is in by a symbol and its gap, with no
  lines joining the levels. A swarm's row is one line, its name, a merge
  glyph while it merges, its count and its fold; what stage it is at is its
  tooltip. A signed-in browser held on another machine is its name and, muted,
  `on` with the machine's: it opens nothing here, so it has no pointer
  and no wash. A signed-in browser whose agent asks for the person ends its
  first row with the needs-you mark, to which the names give way and then the
  globe; while the person has its window it is one
  row that ends in a muted `with you`, with the whole sentence as its tooltip.
  What Core says while the tmux server and the tmux program on this computer do
  not fit together stands under the heading, over the rows and outside their
  scrolling: Core's own sentence, whole, in `muted` on as many lines as it takes.
  It adds its height to the section and takes no row, and it is not there while
  Core is not answering. Then the list gives its whole height to the
  connection notice, which wraps beside the unplug icon.
  When this computer's service has stopped, the notice wraps over a primary
  Start button. Its measured height includes the button. New pane points
  there, or carries the button itself when AGENTS is folded or hidden.
  Before the workspace connects, Start is the default action on the
  unavailable screen, above the quiet Retry connection and Change profile
  buttons. During an update the notice has no Start.
  An agent that asks so sorts with those that need the person, as does the one
  its swarm is under, and keeps a row while it is offline; the row that
  counts its browsers, open or folded, ends with the mark too, before its
  fold. A fold's target is a little smaller than an icon button and nearer
  the row's end. In a panel too short for all of it, the unpinned
  tabs give way first, down to two rows, then the agents list, down to one,
  then the connections, down to their heading and a row, then the pinned
  well, each to its least before the next gives any; the panel shares out
  its column's measured height itself, so New tab, the agents and the
  connections never overlap and the switcher stays in the window. Shorter
  still, the column itself scrolls, so every section stays in reach, and a
  tab gone to is scrolled into its sight. While a
  tab is drafted in a narrow panel, "choosing" gives way before the chevron
  that shows the tab that needs you.
- **Rail** (`sidebar/rail.rs`): the panel collapsed to `rail` (where the window
  controls end), kept as `sidebar_collapsed` in the settings file: the
  workspace tile, the expand button, tab numbers with a pin where the pinned
  ones end and **+**, the agents that need you or work and `+N` others (one
  that asks for you with its browser wears the needs-you mark whatever its own
  state, and its tooltip names the browser),
  Connections, and the switcher as a column. Naming a workspace or tab shows
  the whole panel until the name is done.
- **Content** (`frame.rs`, `pane_cards.rs`): panes as rounded cards on the
  window, separated by `pane_gap`, which is also the resize handle.
  The focused card has a `focus` border and a `focus_halo` glow; the others
  have no outline and their content dimmed to `pane_dim`. A pane whose
  agent needs you has an `attention` border.
- **Pane header**: what runs there and where, and an agent's state as a
  `pane_chip` while it works or needs the person; for an agent, at the right,
  one `pane_account` button, `wash_strong` on hover: the account it runs on
  (`muted`, `attention_text` when low), left out when the CLI named it, has
  no other account here and it is not low, and said without the CLI's name,
  then an arrow and the account it moves to at its next start in
  `accent_text`, named the same way, then the pixel mark its CLI draws in
  its own terminal (`cli_mark`). In a narrow pane the names give way, never
  the mark. Its tooltip (`account_pop` wide) draws a bar for the session and
  the week of the limit the account is read by, with what is left and when it
  is full again (the day the person's own), and under them a model's own
  spent limit; with no figure it says what is known in words. A click opens
  its menu, `account_pop` wide at the pane's right under its header: the
  CLI's name as its heading, **Sign in** first where the pane offers it, the
  CLI's accounts on the machine, each with a bar `account_pick_bar` wide and
  what is left beside it, an `accent_text` check on the one the agent runs on
  or moves to, and its reset on hover, then **Open Usage**. Picking an
  account shows it in Usage, where an agent is pinned to it. Last, a shield
  for whether it starts sandboxed. Settings offers **Always**, **On hover**
  (overlaid) and **Off**.
- **Stopped agent** (`terminal/stopped.rs`): its last output stays, at 70 %
  and at the terminal's own size, moved up by whole rows only as far as its
  last line of text would reach within `over_room` of the pane's foot, under
  a card at most `over_width`
  wide (`field`, a `line_strong` edge, the popover shadow, `over` corners):
  **Stopped 5h ago** in `text_2` (**Not running** when Core gives no time),
  then **Resume**, **Start new** and a borderless muted
  **Detach**, which drop to a second line when the card is narrow. Only the
  focused pane fills a button with the accent: Resume, or Start new once a
  launch was refused. While it starts the card says only **Resuming** or
  **Starting in** the CLI, from five seconds on with the time it has taken, and
  after ten, if neither Core nor the roster has said that the agent is up, that no
  answer has come yet, on a line of its own in `text_2`; a refusal says **Could not resume** in
  `attention_text` with Core's reason whole on its own line (with **Open
  again** in place of Resume and Start new once the roster lists a remote
  agent running). When Core started the agent but its pane cannot open, the card
  says **Could not open** with the open's error, and offers **Open again** and
  Detach; a session that tmux on this machine does not have yet is waited for. Once
  the roster lists the agent running, the card is gone and the pane itself says why.
  One listed stopped again since its start goes back to Stopped.
  A terminal notice stands above the card, even when its reason or buttons wrap.
  In a short pane the card scrolls in the space below the notice.
  When the agent's machine can start it in another CLI, Start new has a
  chevron and opens
  a `start_menu`-wide menu, **NEW CONVERSATION IN**, of those CLIs: its own
  first, ticked (**Current CLI**, unmarked and unticked, when Core does not
  name it), then the others, each by its `cli_mark`; otherwise it
  starts the agent's own. The age is redrawn only when it reads otherwise.
  The card's words can be selected and copied, except those that count time,
  which would end a selection with each step.
- **Reconnecting pane** (`terminal/calm.rs`): a remote pane that opens its
  session again by itself, or whose agent exited and the roster has not been
  read since, is no error. Its last screen stays as it is, with no line and no
  button; after 1.5 s a plain `tag`, **Reconnecting…**, lies over its top right,
  where **Restart pending** does, until the session has sent its own screen.
  With no last screen the reason stands in `muted` with **Open again** and
  **Detach**, neither filled. It stands so under the last screen of an agent
  that exited while the roster cannot say what became of it. When nothing is
  known of the agent because of its machine (`silence.rs`), the tag, or that
  reason, says so: **build-box is out of reach, last seen 5m ago**, or **No
  report from its machine yet**. It ends in an ellipsis where the pane is too
  narrow, and no card calls such an agent stopped. The same words stand in Team's
  tip in the place of the state, under the agent's name in its menu and on the card of
  what it is on, at the top of its Agent card's Overview, all three then **unknown**,
  and on its row in Plans under **STATE NOT KNOWN**, `plan_name` wide at most; none of
  them offers Resume or a new start. Only the menu does, while Core itself lists the
  agent as not known and its machine is connected: **Resume** and **Start new** then
  stand last, after a rule, in `muted`, below Restart and Stop. For an agent on the
  profile's own computer the menu's words are **Not known yet whether it runs**. Its
  pane, when there is no session, says the same in `muted` in the place of an error, and
  under it **It opens here once it runs. To start it, use its menu under Agents.**, with
  **Detach** alone. While Core says that the tmux on that computer does not fit together,
  its menu offers no start and the pane says only **It opens here once it runs.**
  A state marked **stale** stays, and has those words with it while the machine is
  offline.
  Only what needs a person is said in `attention_text` with a filled **Open
  again**, at once, and once: under the terminal, not over it too. What was typed
  and not sent is still said over it.
  The bar says **Can type** or **Watch only** only while there is a session.
- **Message over a terminal** (`Appearance` in `view.rs`): words at the grid's
  foot, in the terminal's own colours, so they show in any theme. An error, as
  typed input that was not sent, stands on the terminal's red, in whichever of its
  ground and text reads better there; where neither has 4.5:1 it goes on from the
  red, toward black or white, until it does or is there. **Sending files to the
  agent…** is work under way and stands on the terminal's ground, washed with a
  little of its text; an error meanwhile is said in its place.
- **Status row** (`status.rs`): under the panes only, a well (`well`,
  `status_row` high, its own radius, `s4` inside its ends) `pane_gap` below
  them and `window_inset` from the window's right and foot. Its words, in
  `text_2`, are `status_item` high, `status_item_inset` inside their ends, and
  touch; a count is in the mono font, Decisions' in `attention_text`, the
  others `muted`, or `text_2` while their word is open. On the left the profile's presence as a pill (an `ok` dot for Active, an `accent` dot for Reachable, a
  `muted` moon for Quiet) that opens a picker of the three, `presence_menu`
  wide and `s10` above the row at its left, each with what it means after it, then the For you group (Decisions, Responses, Notes). On the right
  are Fleet (Plans, Activity, Interactions, Usage, Team, Reviews), Setup
  (Access, Skills, Policies) and the edit control (a `muted` sliders icon,
  `status_edit` wide).
  Decisions counts open decisions, machine joins, site sign-ins and command
  requests. Responses counts unread answers on the newest page. Access counts the
  browsers that something was said of and nobody has seen. Usage shows
  a `status_dot` dot when an account needs attention. Only Notes works without a profile. A
  group starts at its divider (`row-grip`, a hairline with
  `status_item_inset` either side), which folds it to its name, its
  counts summed, on a click or a drag toward it, and unfolds it on a click or
  a drag away; a folded group with its view open reads "Fleet · Interactions"
  in the open tint. Words are measured as drawn: while the row does not fit,
  Setup, then the Fleet, then For you fold by themselves, then leave the row
  whole in the same order; the presence never leaves, and the group unfolded
  last keeps its place. The edit control turns the row into outlined chips
  (struck when hidden), the panel's Agents and Connections switches and Done.
  A mode (rename, attach) takes the place of presence and For you on the left.
  Its keys use the space the visible groups leave in the centre and give way
  whole, the last first. When an unfolded group on the right needs to scroll,
  all keys give way and the edit control stays fixed. A failed save shows its
  error on the left with Retry saving and Discard on the right. That error, and a
  message in the middle, is one line; where the row cuts it, its tip has it whole,
  `list_tip` wide at most.
- **Quick views** (`quick.rs`): a view opened from the row lifts over the
  panes in one frame (`pane` corners, its foot `s12` above the status row; a
  `quick_header` high header with the title in `view_title`, its controls,
  and close at the end; controls that don't fit beside the title go on a line of
  their own under it) and lays its content out for that frame. A choice
  among a few is `segments`: a well with its ring, the chosen one washed.
  Access, Skills and Policies put their list (`reader::list_column`,
  `quick_list` wide: a search well, plain capital headings and `row` high
  rows in the interface font) beside the open item once the frame is
  `quick_split` wide, the first item open; the open item's name, its actions and a `Quiet` **Copy**, and whom it
  reaches in `reach_pill`s stay above its scrolling text, at most
  `quick_prose` wide, which a skill's description leads as a plain
  paragraph. Quick views have colours of their own, not the lifted ones of
  menus and Settings: the page is `chrome` a step toward `text`, its wells a
  step below it and its rules and well edges one colour, a step toward
  `muted`; a light theme keeps its page. The frame alone paints the page, so
  no square corner shows past its rounded one. Quick view headers carry no subtitle. Narrower, list and reader take turns. Plans groups the agents by how they are, a card
  a group and one row each, and opens an agent in its place. Notes lists its
  notes by name alone, the bin beside the name (there on the open note, under
  the pointer on the others); the open note's name stays put while its text
  scrolls, with a rule and a fade under the name once text is above, a fade
  at the foot while more is below, and a thumb at the edge. Interactions is three
  columns (below). Reviews opens one in place of its list (below). A link
  chosen in a quick view opens an answer in Responses, a plan item in Plans or a
  document or sheet in a pane; Decide always opens Decisions. A view switched
  off in Settings closes if it was opened from the row, and stays open if a
  link or decision opened it.
- **Popovers** (`frame.rs`): menus and Jump open where they were invoked, over
  everything, and close on Escape or a click outside.

## Tokens and themes

Token groups and their roles are described in [Write a theme](docs/THEMES.md),
which also describes the theme file format and VS Code import. The built-in
themes define the same names (`[color.dark]`, `[color.light]`,
`[terminal.dark]` and `[terminal.light]` in `tokens.toml`). Views read the
theme in use through `design::colors()`, every other token through
`design::tokens()`, and apply `[text.*]` styles with `components::text`, so
any theme can change them. The bundled themes are JSON in
`crates/app/assets/themes/`.

A colour that belongs to another (a menu's ground to the surface, a wash to
its state colour) has a rule in `themes/made.rs`, so a theme that leaves it
out never shows the built-in theme's. A new colour token gets a rule there
unless every theme must choose it; a test holds each rule close to what Dark
and Light themselves use. A colour a parent theme chose is kept, but for those
of a theme of the other kind, light or dark, that do not do in this one
(`themes/made/other_kind.rs`). Settings and quick views have a page of their
own in a dark theme (`design/pages.rs`), and a theme's words are made to read
there in the same way; Dark's own stay as they are. A dark theme's menu lies
14 % from its pane toward its text, and nearer, down to 5 %, where its words
would not read on it. With soft words it is then darker than the window and
Settings' page, and its edge and shadow set it off.

Code is coloured by what a word is, with these tokens and no others, in the
code view and in a fenced block of Markdown that names its language. Changed
lines are only in the code view:

| In the code | Token |
| --- | --- |
| Keywords | `violet` |
| Types | `info` |
| Functions | `code` |
| Strings; numbers and constants | `code_string`; `code_number` |
| Comments and punctuation | `muted` |
| Other text | `text_2` |
| `+` and `−` beside a changed line | `ok`, `attention_text` |
| Behind a line put in, and the words put in there | `added_wash`, `added_strong` |
| Behind a line taken out, and the words taken out there | `removed_wash`, `removed_strong` |
| The caret, and the line under what an input method composes | `accent` |

Every shipped theme is held to these contrasts by one test
(`themes/tests/contrast.rs`):

| What | Where | At least |
| --- | --- | --- |
| Words and names (`text`, `text_2`) | Everything they stand on, a row under the pointer or chosen too | 4.5:1 |
| Labels (`muted`) and coloured words | A page and a menu; coloured words also on a card and on their own tint, errors and `ok` in a page's wells too, `info` on its panel | 4.5:1 |
| The same | The window and its wells; the accent's tint on the window (the workspace's tile, and its slot at the foot) and on a menu, where it holds the chosen icon and no word; a card or a list's row under the pointer, for `accent_text`, `ok` and `info` a chosen row too; labels also in a page's wells, on cards and rows and on a quiet button | 3.5:1 |
| The same | A menu's row while it is washed; a count in the status row while its word is under the pointer; a `Danger` button under the pointer in Settings | 3:1 |
| Code, every colour of it | The pane, both washes of changed lines, and a block of code on a pane or in a quick view | 4.5:1 |
| Words put in or taken out | `added_strong`, `removed_strong` over their line's wash | 4.5:1 for plain text, 3:1 for the other colours |
| `+` and `−` beside a changed line | Their line's wash | 3:1 |
| Dots, bars and icons | A page, the window and a menu | 3:1 |
| The terminal's cursor | The terminal's ground | 3:1 |
| A message over the terminal that something went wrong | The terminal's red | 4.5:1, but for One Light |
| `faint`, in rings and line numbers | The pane; changed lines; the window's foot | 3:1; 2.9:1; 2.4:1 |
| `faint`, the words of a button that is off | A card and a menu | 2.4:1 |
| That button's edge: `line_strong`, on a menu `menu_line` | A page and a menu; a card | 1.2:1; 1.1:1 |

A menu's row is washed only while it is pointed at or chosen, and its words
keep 4.5:1 at rest; so do the coloured words of a card and a list's row, lit
no longer than that. A count in the status row keeps 3.5:1 at rest. Words put
in or taken out are short marks in a line that itself keeps 4.5:1; their ground
is made weaker where code would not read on it, but never so weak that it no
longer stands out from the line. The sign beside a line needs less because the
line's ground says the same; where `ok` and `attention_text` are words they keep
4.5:1. In the pane with the focus the terminal's text has 4.5:1 on its ground,
and selected text on the selection; the other panes' terminals and a stopped
agent's last output are dimmed on purpose and have no floor. A view in a pane
without the focus is dimmed to `pane_dim` too. Its `text`, `text_2`, `muted`,
`accent_text` and `attention_text`, and the sign that an agent needs you, have
for their floor what 0.85 gives in the weakest theme (`DIMMED` in the test); its
other colours have none. The test also tells the states of a row from each other,
the pinned tabs' block and the status row from the window, changed words from
their line, and the colours of the code and of an agent's state.

A program picks its text's colours itself, so the grid holds them to 4.5:1 as
it draws (`view/readable.rs`): one that reads less on its own cell's ground
goes toward black or white, just as far as it needs, and one that reads already
is drawn exactly as it was chosen. Text a program asks to be dim has 3:1, so
that it stays weaker than the text around it. Left as they were chosen: box
lines, blocks and Powerline's signs, which draw frames and pictures and are not
read; hidden text; and the theme's own colours of selected text and of the
cursor, where the line under or through a text is held to the colour it is on.

A pair under its floor stands in the test by name with the contrast it has.
Nord's `attention` does as a shape, on purpose: it stays the red of Nord's
palette and shows by its hue, with words beside it. One Light's message on the
terminal's red is white and has 3.67:1: dark words have 4.55:1 there and read
worse. No other theme has one. A new pair of colour and ground gets a row in the
test.

`[font].terminal_size` in `tokens.toml` is the built-in terminal text size
that fresh settings start from; it is not a theme setting, since the terminal
text size is chosen in Settings.

Each applied theme stays in memory until the app quits, so the views keep
plain references to its tokens; applying the same theme again reuses it.

## Components

`components.rs` defines the core chrome and re-exports shared pieces from
`components/{views,cards,conversation,interactions,reveal,scrolls}.rs`. Individual
views also compose these pieces locally. Both use the design tokens.

| Component | Anatomy and states |
| --- | --- |
| `row` | Rounded row; `selected` fill when selected, `hover` fill on hover |
| `nav_row`, `nav_icon_button` | A row standing on the window, `wash` on hover and `wash_strong` when selected; a square button washed on hover, `wash_strong` inside the workspace block, which is itself washed on hover |
| `window_fill`, `window_at`, `wash` | The window's gradient, its colour at a height, and the text colour at `wash` or `wash_strong` laid over it |
| `icon`, `tick`, `icon_button`, `icon_button_if` | Lucide icon in one colour; the check that marks the one chosen on a menu or a pane, in `accent_text` (`on_accent` on an accent fill); square button, `selected` fill on hover; one that is not `ready` has no hover and no hand, and one that steps through a list is at 0.35 at the list's end |
| `keycap`, `key_hint` | A key in a cap (status row); a key at a row's end |
| `button`, `button_if` | `Primary` (accent fill), `Secondary` (field with border, `wash_strong` over the field on hover), `Quiet` (small, a wash of `text`, as in Settings; `chip` high in a pane's header, as **Take over** and **Open in Chrome**, since the header cuts a taller one), `Danger` (attention text). One that is not `ready` is off: a `line_strong` hairline around `faint` words and icon, no fill (`Danger`: the words alone), as large as before, with no hover and no hand; on a popover its hairline is `menu_line`, and `rule_strong` where one button lies on several grounds, as Verify beside a one-time code. A button with nothing yet to act on is off as well: Add or Verify beside an empty field, Attach session with no session chosen. One whose words say that work goes on ("Sending…") keeps its look, and a first-run screen's main button is `muted` on `field` when off |
| `dot` | Small filled mark: needs you on tabs and slots, and the status row's presence dot |
| `switch` | On and off: an `accent` track with the knob at its end when on, `line_strong` when off |
| `profile_mark` | A profile's first letter on a neutral rounded square |
| `scrolls_y`, `scrolls_x`, `scrolls_when`, `list_thumb`, `edge_thumb` | Every area that scrolls, used in place of the framework's own `overflow_*_scroll`: while more is there than fits, a rounded thumb `scroll_thumb` thick stands at its edge, the text colour at `thumb`, as long as the share that shows. It is there at rest, not only while scrolling, so an area says it scrolls before anyone tries. `list_thumb` is a virtual list's, `edge_thumb` one for an area wider than the pane it is in. The switcher's and status row's icons, which scroll sideways, have none. An opened document gets the same thumb from the theme's styles |
| `menu`, `menu_item`, `menu_item_if`, `menu_subject`, `menu_heading`, `menu_rule`, `over_pages` | Menus and tooltips sit on `menu` with a `menu_line` edge and the popover shadow, inset `menu_padding`. A tooltip that is not a `Tip` is wrapped in `over_pages`, or a web page beside its pane covers it. Items are `menu_row` tall, with a `menu_icon` icon centred in an `icon_large` slot and the `wash_strong` wash on hover; one that is not `ready` has no hover and no hand. A menu's rows take that wash chosen or under the pointer, its chips when chosen (under the pointer their words brighten), never `selected` or `hover`: those are a pane's fills, and a theme's menu may have the same colour. In Jump the keys move the chosen row, so it also has a chevron in `accent_text` in its icon slot, which tells it from the row under the pointer. A subject header pairs the name with its state or ID. A section heading sits at its foot, `menu_heading_foot` over what it heads; a rule is in `menu_line`. Only section labels use uppercase. Items align the mark, label and key; a check goes before the key. The presence picker, workspace menu, a tab's and an agent's menu are at least `presence_menu`, `workspace_menu`, `tab_menu` and `agent_menu` wide and grow to their longest row, so no word or key is cut; a workspace's name in them is cut at `popover_min_width` instead of widening the menu; the New workspace popover `profile_popover`, opening upward from the switcher strip's New workspace button. Its profiles are menu rows too: never filled, the keys' row ticked, and a ready profile its name alone. |
| `agent_symbol`, `agent_symbol_in` | Needs you: filled `attention` circle with "!". Working/starting: rotating `accent` arc with a play mark (`motion.spinner_ms` per turn). Idle, or stale, with runs of its own: a softened `accent` ring with `accent` pause bars (`waiting_symbol`). Otherwise idle: `faint` ring. Offline: `faint` horizontal dash. Unknown or stale: dashed `muted` ring with "?". `agent_symbol_in` draws it smaller beside a line smaller than a row |
| `script_symbol`, `review_symbol` | Under an agent: a running script's prompt (`run_mark`) with a blinking cursor; a running review's pulsing dot, a queued one's still `faint` ring and dot |
| `empty_tile`, `empty_state` | Icon tile, title, explanation and actions, centred |
| `field_frame` | Text field frame, `accent` border when focused |
| `view_heading`, `view_toolbar`, `view_footer`, `column_footer`, `column_strip`, `column_inner` | A view's uppercase section label with a note; its control row; its bottom row of keys, each in a keycap, and a note; that row inside the workspace views' centred column; any other row put on that column, its ground and rule still across the pane; the column's width less its margins. The bar, the content and the footer of a workspace view share the column, `list_width` wide with `s24` inside it at each side, so they start and end on the same two edges at every pane width |
| `chip`, `segments`, `segment`, `segment_if` | Filter pill, filled when on; a segmented control's frame and its choices, one that is not `ready` with no hover and no hand |
| `rule`, `rule_strong`, `surround` | Edges and rules inside a reading surface, made from the text colour at low strength so they stay quiet on any theme's ground; the same colour, barely there, behind an opened row and the lines under it |
| `mark_quiet`, `mark_pointed` | A timeline mark for what is not an agent at work (a browser held, a command run): the text colour, quiet; and any mark lifted toward the text while it is pointed at |
| `over_picture` | The ground of a note laid over a picture, such as **Picture of the version you last opened** on a pinned document's card: the ground colour, nearly solid, so the note reads on any page |
| `pill_group`, `choice_pill` | Pills choosing among a few, the chosen one on the `selected` ground: the workspace views' tabs standing alone, and inside a rounded group where the choice is a view's own, such as Open and History, or Unread, All and Archived |
| `stacked_meter`, `legend` | A bar split by shares and a swatch with label and value. Usage draws a single share with its own `meter` in `views/accounts/render.rs` |
| `badge` | Small mono label, such as an agent's CLI |
| `machine_tag` | Another machine an agent runs on: `server` icon and name on `field` with a `line_strong` border; `attention_text` and `name · offline` when that machine is offline or gone. In the panel it gives way last: an agent's name shortens first, down to two fifths of the room the two share, and only then the tag. The row's options button is there only while the pointer is on the row and takes its room from the same line, so nothing lies over the tag. Its tooltip there has the machine's whole name and whether it is online, or when it was last seen |
| `glance_items`, `glance_counts` | What an agent's row counts of everything under it, open or folded: running reviews (a still ring and dot), agents in its swarms (`users`), browsers (`globe`, no number for one). The sidebar appends the agent's own running (`agent-play`) and queued (`clock`) counts. These give way first as the panel narrows, whole and from the end, before the name or its `machine_tag` shortens. `accent_text` while it runs, `attention_text` when it needs the person, as when an agent asks with one of the browsers, which the needs-you mark at the row's end says while the counts are out of sight, `muted` otherwise; zero items are not drawn. Each is a `glance_icon` icon, 4px from its number in `status` text |
| `fact` | A label and value, one line of an agent's card |
| `tool_card` | An agent tool to pick, for a profile's first agent and for Add agent alike: a radio mark (a turning arc while it installs), the name in `row_selected` and its state in `meta` (for an agent, whether it starts signed in or asks to sign in; for a first agent also **Not signed in**, which the main button puts right, **Checking…** with the turning arc until Core has seen a tool just installed or updated, and **Can't be used yet**, whose reason stands under the cards; **Updating…** and **Couldn't update** where the main button updates a tool that is too old), `attention` when it needs the person; selected, the accent tint and ring. Callers add the click and any Install or Update |
| `filter_frame`, `choice_frame`, `choice_peek_slot` | A list's filter; a selectable chooser row (the new pane's agent tree under an agent); and the room at a row's end, `icon_button` wide, for the chevron that looks inside a group or folds an agent |
| `view_header`, `keep_double_click`, `fresh_click`, `back_button`, `pill`, `info_card` | A view's 28 px header; what a control in a pane's top strip is wrapped in; the click of a button that takes the place of the one that asked, which the second press of a double click never answers; the reading view's way back; a tag; a summary panel |
| `agent_mark`, `agent_tile`, `machine_chip` | An agent's upper-case initial on a round tint from its name (`access_mark`, `access_mark_large`); the same initial on a square tile of the `selected` ground, the agent's mark in the workspace views (`decision_mark` on a decision's card); the machine a grant is on, a server icon and its name in a mono badge |
| `reach_pill` | Who loads or is given what a quick view's reader shows, on the line under its name: a name on `wash_strong`, and how many agents that is, muted |
| `tag` with `Tone` | How something is delivered: `Plain` for `all` and plain facts, `Tag` in the accent tint for a tag, `Quiet` outline for a direct assignment; a state: `Attention` for one that needs the person, such as a group with members waiting, `Done` for one that is settled, such as a grant active in the agent's launch |
| `grouped_page`, `group_title` (`group_heading` over elements), `group_label`, `group_card`, `group_row`, `group_note` | How a view lays out a list people browse: a padded page with a centred column no wider than `grouped_width`; a major section's title (`group_title` text) and one line saying what it holds; a subgroup's label, which may be a `tag`; rows on a rounded `panel` card, one line each, `group_row` tall, separated by hairlines, with a name, meta on the right and a chevron; a quiet line for what a section does not list |
| `grouped_strip` | Any row over or under a grouped view's page (a summary, a toolbar, a notice, the footer), on the page's column: the row's first and last things stand on the column's two edges at every pane width, while the row's ground, rule and cursor still cross the pane |
| `number_tile` | A round tile with a position, such as a policy's place in a brief |
| `views::listing` (`side`, `choice`, `writer`, `grid`, `card`, `rows`, `row`, `line`, `overlay`, `sort_button`, `order_button`, `archived_note`, `question`) | The Documents, Sheets and Code lists across the pane under one bar (its sort—`order_button` on Code for newest and title, without writer—and Add document on Documents, at the right): a `list_side` column with the search, the shelves (**All**, **New and updated** with a dot while anything is unread, **Archived** for Documents and Sheets; **All repositories** with `layers` and **Being changed** with `pencil` and an accent dot while any worktree is being changed for Code, and there **Not saved** with `file-text` as long as something is in it) and **Written by** (or **Agents** for Code, showing the working symbol in place of the time while an agent works), each writer with their latest time. On Documents and Sheets, a **Pinned** grid of cards, four documents or three sheets to a row, only on every item with nothing searched, and the rest one line each in rule-bordered groups headed by day (Today, Yesterday, Last week, then by month); another sort is one group with no headings. A line is title (weight 500 while unread or being changed), tag (on Code, up to two being-changed worktrees from `list_two_tags` wide and the newest one below it, as neutral 20 px `wash_strong` tags on `radius.key` in `text_2` and `label` size with mono `+n` in `ok` and `−n` in `attention_text`, no tag until a worktree's changes have been read; a tag shrinks its name with an ellipsis before the title while keeping its counts whole; a swarm's worktree has no tag, and its agents go by the name of the agent that started the swarm), what it is about (on Code, the newest commit subject or a repository error), writer or agents (left out once one is chosen) and a mono time whose tip gives the exact time, the detail and, for a card, what it is about. On Documents and Sheets, pin and archive (Restore when archived) show on hover and on the keyboard's item, over the card's or line's top right. Under `list_slim` the column folds into a search and a button opening its choices, both in the bar, and cards lie on their side two to a row, or one under `list_slim_pair` so the title, writer, new and the whole date fit (under `list_slim_bare` without the picture of the page), their page or rows `SLIM_SCALE` smaller beside the title. Rows and cards are raised off the pane on `raised`, `raised_hover` under the pointer or the keyboard; a document card's title has a 1.4 line height and two lines, one on its side, and a sheet card's one, each ending in an ellipsis when cut, so the footer keeps its room at the card's foot, and the cover's outer corners are rounded as the card's; the bar's **Documents**, **Sheets** and **Code** are `view_tab` tabs on `wash` |
| `views::videos` (with `listing::long`, `order_button`) | The Videos list, on the same page, column and bar as Documents and Sheets. The column has the search, **All videos** and **Made by**, each agent with their latest time. Every video is a card, four to a row, two or one when slim, under a heading for its day; ordered by title there are no headings. Unlike a Documents card it has no frame and no ground of its own: a page needs a card to lie on, a still is a picture already. A card is its still in 16 to 9 on `page_ground`, whole and never cropped, rounded by `radius.card` with a hairline `rule` edge laid over it and the length on `over_picture` at its bottom right, then `list_video_words` for one line of title and a line with agent and time, both from the still's left edge to its right one. The time is in the interface's type there, not mono. Under the pointer the edge is `rule_strong`. The keyboard's card has `selection_ring` round its still, `space.s4` outside it on the page's ground: without a ground to raise, a stronger edge alone would be the pointer's mark, and over a still the half see-through ring takes the still's colour and is gone on a bright or orange one. A title too long for its card ends in an ellipsis and is whole in its tip. A video without a readable still shows the film icon; one still being read shows only the ground, so nothing flashes. When a later page cannot be read, the cards stay and **Try again** stands under them; when the first page of a new search, agent or order cannot, the old cards go and **Try again** stands alone. With a Core that has no videos the page only says "Videos need a newer Agent Interface Core". A card opens its video in the list's place, under the reader's bar with the way back, title and author. It fills the pane on `page_ground` with WebKit's own controls: they are what people know from the web, and the one exception to the app's own set. What cannot be played says why in one line, to select and copy, where the video would stand; one that is no MP4 also says what to ask for in **Chat**, unless its record names no agent that is still registered. **Chat** ends the bar and `C` opens it, as in a Document: the panel stands beside the video, which gets narrower, or over it in a pane without room for both. The message box shows the moment that the message points at as its `composer_reference`, with an `x` `icon_button` that takes it off; without it the version stands there. On a message the moment is a button that shows it, and a panel over the video closes for that. Before **Chat** stand when the open version was published, which opens **Versions** as in a Document, also under `list_slim`, as this bar has no **More** to put it in, and over an older version **Show the newest**. A history that cannot be read has **Couldn't be read. Try again** at the foot of the menu. In the chat a correction's `thread_pill` is a button that opens it. While another version is looked for the bar keeps the title |
| `reader_column`, `reader_label`, `callout`, `notice`, `link` | A record reader's centred column (`reader_width`); an uppercase label; a tinted block (`Attention` for what the person should notice, such as a newer answer correcting this one, `Follows` for what follows an answer); a notice such as a correction with its action; accent text that acts |
| `step_dot` with `Step` | Where a direction, work item or step stands, `plan_dot` wide: an `ok` check on a soft `ok` fill done, the turning arc around an `accent` dot while its agent works on it now, a still `accent` ring around that dot while it is the current one and its agent is not running (`Step::Current`), a `muted` ring next, a dashed ring in outline, `!` on `attention` while it waits on you, two `info` bars while it waits on other work, a dash dropped. Always beside its state in words |
| `views::plan_tree` (`refresh`, `fleet`) | Plans, a quick view: refresh in the header; then the agents in groups named by how each is, in this order, empty ones left out: **NEEDS YOU**, **WORKING**, **WAITING**, **IDLE**, **STOPPED**, and **STATE NOT KNOWN** while the roster cannot say. A group is a `group_card` under its label, a hairline between its rows. A row is at least `plan_row` tall: the agent's symbol and name, the work it is on in `text` and under it, in `status` text, one word (`Now` only while the agent works, else `Next`; `Waits on you`; `Waits on` and whom) before its agent's own words for the step or the question; then how long a stopped agent has been so, **Decide** or **Resume** where that is what it needs, its work on a track (`plan_track` wide, left out below `quick_split`) whose Now line stands at the same place on every row, finished work left of it and the rest right, and a chevron. Below `quick_split` the first line holds the symbol, the name, that button and the chevron, and the work and how long the agent has been stopped stand under it, in the row's width. Beside a title, a `Waits on` label takes at most half the row, with an ellipsis for a long name and the full name on hover. What an agent wrote wraps and is never cut. An agent opens in its place on the same card: its own explanation of the plan first, then one direction with how much of it is done, its work behind a rule that drops from the direction's mark, and the chosen item's steps behind a second rule; other and finished directions fold under them. The view adds no line about agents without a plan or with nothing under way, and has no swarm's agent |
| `views::decisions::queue` (`card`, `documents`, `context`, `choices`, `option`), `views::decisions::head` | A decision's card in Decisions, in the order the person needs to decide: who asks, about what and when in a head that folds the card, on one line, or on an open card without room for that with what it is about whole on a line of its own under the name (the first card comes open, the rest folded to the question and one line of the outline; a check in `ok` once it has an answer); the question in `card_title`; the agent's outline, whole; the Documents and Videos it gave as context, one under another, each a `file-text` or `film` icon and its title in `info`, never behind a toggle; its background, open until **Hide context** (headings at the body's size, pictures and Videos where they stand among the rest, then what the answer unblocks and **Sources the agent had**); the options one under another in a `field` well, each a `decision_radio` mark, its label, the agent's own explanation, the pictures and Videos that belong to it in the agent's order (a press on one opens it and chooses nothing; they stay when the context is hidden) and a **Recommended** `tag`, the chosen one on an accent wash; the note field across the card, one line while empty and growing with what is written. All of it is the agent's writing and is never cut; the interface adds only the two toggles and the tag. Under the queue, **Nothing is sent until you submit**, the shortcut and **Submit** |
| `views::decisions::pictures` (`image`, `frame`, `video`) | A picture in a decision, in the queue and in History. Its room is as tall as the picture will be drawn, at least `decision_option`, or, where its size is not known, three quarters of the text's width, and `decision_picture` at most, from the first draw, whatever comes, so nothing under it moves. In History one that belongs to an option has that option's label over it. The picture stands at the foot of its room, right over what it shows, and at the text's left edge, whole, as large as the room lets it and never larger than a point for each of its pixels, with `slot` corners and a `rule` hairline around the picture alone. Until it is there the room is a quiet `field` ground with nothing on it; when it can't be shown the same ground says why on one line in `muted`, with **Try again** only where that can help and **Open its Document** where the app can't draw it. One known beforehand not to be drawn here has no room, only its text and that way to its Document. What it shows stands under it in the prose's own style. A press shows it over the window in the viewer conversations have. A Video's still has the same ground, corners and lines, in a room of the Video's own shape, `decision_picture` tall at most and never larger than the Video; the still lies in it whole, with its length in the corner on `over_picture`, and a round play mark (`decision_play`) on the same. Without a still the ground holds a `film` icon and the length. A press on either opens the Video, in the version the decision was written with, in a pane. Its title and what it shows stand under it; one no longer found says so beside its title and has no room. |
| `views::activity` (`agent_row`, `Line`, `Frame`, `legend`, `head`, `foot`) | Activity, a quick view with its own size (`activity_width` by `activity_height`): who worked, and when. The header names the colours beside the title (whole names give way when it narrows) and holds **Last hour**, **Today** and **7 days**; under it a clock whose labels stand at the hour they name, left out where they would run into another or into **now**. Only standing agents that worked or waited on the person in that time, or ran something in it, have a row, `activity_row` tall (one that only ran something has no line of its own, and keeps its row when the states could not be read): those that need the person, then those working, then by who worked last, whatever machine they are on. When nobody did, one line says so. A row is its symbol, its name and, under it, its CLI's mark, its model, the machine when that is another one, and an icon and a number for each kind of thing it ran, only those there are; then its line, bars `activity_line` tall, `accent` where it worked and `attention` where it waited on the person, with an `activity_strip` in `info` under it while agents it ran were working. There are no clock rules and no empty tracks: a space is time in which nothing happened. A pause shorter than `activity_pause` does not break a stretch, and working and waiting never join; a stretch too short to see is a sliver, never hidden under the next, and where there is no room left for one it joins the bar before it. A row that holds anything opens on a `surround`: its swarms by name on `activity_sub` lines, those running open to their agents (`activity_member`, over a faint band for how long the swarm has run), more than three finished ones folded into **N more**, then **Reviews**, **Browser** and **Runs**, `activity_bar` marks with a failed one in `attention`. An open line draws no bars, since the lines under it do. Only what opens answers to the pointer, and its words can be selected without opening it; a bar says when it was and how long, and what where its row does not, and one that joined others says that of each, what it was too; a running swarm's name says when it started, and an agent of it its role and exact model. The foot is there only to say what could not be read |
| `views::accounts` (`machine_select`, `account_block`, `left_cell`, `meter`, `select`, `cli_section`, `agent_row`) | Usage, a quick view of one machine at a time. The header holds the machine as a quiet select, whose menu lists the profile's machines with their account and attention counts and names the profile, then Refresh, a small **Add account** and the **Accounts** / **Agents** segments. Refresh dims while the machine’s accounts are being read and returns to normal even if the figures stay the same. **Accounts**: column labels once (`usage_group`, `usage_left`, `usage_resets`), then per CLI a title with a **+** over a `group_card`. Where automatic switching is available, a switch below the title shares a wrapping line with the percentage select, the next account and the last change of default. With the switch off, the line omits the owner’s own change. Both tabs warn beside a manual choice already at the threshold. An account is one line per quota group, each with a figure and a `usage_meter` track for the session and the week (neutral, `accent` when low, `attention` when spent, faint when stale, dashed where there is no figure) and the reset as a date; it opens in place to its login, who used it this week and where it is kept, and its **⋯** menu holds Make default, Rename, Renew login and Remove, which is confirmed under the line it was asked from. Narrower than `accounts_narrow` the meters go and the figures and resets are written under the name. **Agents** groups rows by CLI, with its default account as a select beside the title. Each row has a symbol, name, account menu and share of the week (`usage_account`, `usage_used`). A fixed account shows its name. An inherited account shows **Same as** and the initiator’s name above the account for the next start. If the source is unknown and there is no pin, **Source unknown** appears above that account. The row marks pending account changes and its tooltip gives the mode, remaining quota and next account. Agents with no use this week, no fixed account and no pending changes can fold into one line, including those that inherit an account. |
| `plan_peek` | The card shown while the pointer rests on an agent's name in the panel or a pane header: what the agent is on, from its plan. A swarm's agent has no plan, so its card is its name, its state, what it is for and why its messages are held |
| `views::reader_bar` (`frame`, `newest_pill`, `changed_pill`, `version_button`, `headings_button`, `more_button`, `bar_menu`, `name_menu`, `version_row`, `menu_row`, `menu_note`) | The one bar over an opened document, sheet or repository, `quick_header` high across the pane: **Documents**, **Sheets** or **Code** with its arrow (`reader_back`) and a rule, the title in `reader_title` with the whole title in its tip, the writer (or worktree name for Code) in `muted`, whole in its tip too, in Code while the files column is away the worktree and the open file as below, then the reader's controls at the end, `reader_gap` apart (for Code **Previous change** and **Next change**, each `reader_control` square with a `chevron-up` or `chevron-down` in `muted`, only while the worktree has changes, then `panel-left-close` or `panel-left-open`, **Hide the files** and **Show the files**, unless a file has still to be chosen, then **More** while a text is on screen, whose menu has one row, **Wrap lines**, with a `tick` in its icon's place while the open file's lines are broken to fit, and last **Chat**, the `conversation_toggle`, where agents can be asked about the worktree). Over an earlier version than the newest, **Show the newest** on `accent_soft`, shown only once the newest is known (from the check for a newer one, the history or the newest read), opens it, with its own date and writer while it is read. Over a sheet's newest revision, **N changed** in the same pill with a `chevron-down` counts the rows changed since the newest earlier revision this person opened, in the tabs compared so far, and goes to each in turn; each changed cell has a `change_mark` bar in the accent whose tip says what it said before, a moved row one by its number, and another tab found changed a `dot`. Where there is no room the title is cut with an ellipsis, down to nothing, and only then the writer, so that the controls stay in the bar. While the files column is away, Code names the worktree in `text_2`, behind `git-branch`, and the open file in `text`, each in `text.status`, cut with an ellipsis and whole in its tip (the file with its path). Where the repository has other worktrees the worktree is a button with a `chevron-down`, washed on hover, whose menu (as wide as its widest row, but at least `list_side` and at most 480 px or what there is up to the pane's right edge, under the button's left edge and in a narrow pane moved left to keep `list_side`) lists them as the files column does, the open one marked; a row opens one. The file is such a button too as long as the worktree has changes, with its `+n` in `ok` and `−n` in `attention_text` before the chevron; its menu, always `list_side` wide as only the rows in sight are drawn, lists the changed files flat, in the rows of **Changed**. Both open with the open row in sight and scroll beyond `bar_menu_max`. These names have what the way back and the controls leave them, so that these stay in the bar at any width: the repository's name gives way first, down to nothing, then the worktree, which has 240 px at most and as a button keeps 48, then the file's name. Under `list_slim` the repository's name is not there, nor `git-branch` and the counts, and a repository with one worktree keeps its own name in place of it. While the column lies over the code, which lists both, the worktree's name stands alone and has all the room. Under `list_slim` the way back is its arrow alone (`reader_control`) and the writer goes, the file's name stays, and so does when the version was kept: **Versions** heads **More** instead, that time at its end, and its menu opens under **More**. The version being read shows when it was kept (Today, 04:48; Yesterday, 21:26; 18 Dec) and opens **Versions**, a `versions_menu` wide menu under the bar's right edge, at most `bar_menu_max` tall and never past the pane's foot, scrolling beyond: each version's time (`version_stamp` wide), its writer in `muted` (over a sheet whoever made that revision, by kind when unnamed) and a `tick` on the one shown, its tip the exact time and revision, then **Older versions** or **Reading…**. A document or sheet whose history cannot be read keeps the older and newer arrows instead until it is opened or read again; an older page that fails leaves the menu as it was. A sheet's revision is stamped when it was made, and the one chosen opens at the tab being read. Over a document of more than one heading with words besides its title (a first heading alone at the page's highest level, left out), **Headings** (`reader_control` square, `align-left`, in `muted`) follows **Versions** and stays under `list_slim`; it opens an `outline_menu` wide menu, as tall at most as **Versions** and scrolling beyond, of its headings in the page's order, `row` high on `menu_item` corners in `text.row` and `text_2`, each `s10` in plus `outline_step` for each level below the highest listed, cut with an ellipsis; one chosen closes the menu and scrolls the page to it. The headings are read from the page as it is made, and the page is told only which heading by its number in the reader's own fixed script, telling nothing back, so no heading is marked as the one being read. **More** (`reader_control` square, `ellipsis`) opens a `more_menu` wide menu of `menu_row`s, each a `muted` icon and its words: Pin or Unpin, over a sheet **Copy the whole tab** (**Copy the shown cells** when the tab is larger than its page), **More from** the writer, **Read it again**, then Archive (a document goes back to its list with Undo; a sheet asks first, over the sheet) or Restore once archived. **Share** (`share-2`, its word in `text_2`; its icon alone under `list_slim`) always shows and opens a `share_menu` wide menu, as tall at most as **Versions** and scrolling beyond: under "Share with" each connected profile as a `peer_row` with its letter on a `share_mark` square, its name, how the last share to it of that revision went (`attention_text` when it failed; each profile keeps its own, Retry under its own key) and **Share** (over a sheet its tip says it shares the whole workbook, every tab), **Retry** or an `ok` check, and a profile no longer connected keeps the row of its share there without **Share** or **Retry**; without Pro the one Pro-tagged entry; where Connections are not read, nothing of this. Then a rule and saving: **Save as a file** for a document once its page is read (its stored HTML with its pictures written in, none of the reader's markers; why it was not saved shows beside **Share**), or a `share_save` row of **XLSX**, **CSV**, **TSV** and **JSON** for a sheet. Every bar menu stays in its pane: in a pane too narrow for its width it narrows to the pane less `s8` each side and moves right of its button just enough that its left edge is in the pane; the menu of a name in Code, which hangs from the left edge of its button, moves left until its right edge is. Over a document, an open bar menu (**Versions**, **Headings**, **More**, or **Share**) cuts its rectangle out of the page so the rest of the page stays live around it (if a quick view or Settings also lies over the page, one rectangle spans both; where the cut is refused, the page is hidden as before). Opening the menu releases the page's focus so the menu takes the reader's keys and Escape closes it; a press on the visible page also closes the menu |
| `views::code::saving::shelf` (`not_saved_choice`, `not_saved_page`, `not_saved_question`) | **Not saved** in the Code list, in the place of the repositories: `rows` under the heads **Unsaved changes** and **Kept for 30 days**, only those that have any. A row is the file's name, its folder in `muted`, for a kept text whose it is and until which day, and the worktree in `text_2` at the end, `list_who` wide at most; its tip is the whole path. In a slim pane the folder gives way first, then the worktree, then what is said of the text, and the name last. An unsaved file opens with a click. One in a worktree that Code cannot open, and every kept text, opens nothing and ends in the `link`s **Copy text** and **Delete**, which asks once with `question`. Where the bytes of another program are no text, the file they are in stands in the place of **Copy text**, in `muted`, and in the tip. What could not be done stands in `attention_text` in the place of the folder and of what is said of a kept text, and gives way as that does. The search and the choices lead back to the repositories, and there is no sort button meanwhile |
| `views::code::files` (`open_body`, `files_column`), `views::code::worktrees` (`worktrees_section`) | An opened repository's files column: `list_side` wide (190 px under `list_slim`, beside the code while a file has to be chosen) with a `rule` right edge. Put away from the bar it leaves its room to the code, in every repository opened in the pane, and is there again while a file has to be chosen. Under `list_slim`, of what an open conversation leaves of the pane, it is away from the start, and lies over the code when it is shown: `list_side` wide, or as much as leaves 40 px of the code free beside it, on `surface` with the popover shadow. A press beside it, Escape or a chosen file closes it. At top, `segments` with **Changed N** (dimmed and non-interactive without a zero when clean) and **All files**. Below it, 24 px rows (`radius.menu_item`, `text.row`, `file-text` in `muted`) windowed inside `scrolls_y` so only visible rows plus overscan register `row_text`: **Changed** shows name, immediate parent folder in `muted` only when two changed files share a name, and mono `+n` in `ok` / `−n` in `attention_text` (no numbers for binary/uncounted, deleted names in `muted`, full path and prior name for renames in the tip); **All files** shows chevrons, 14 px indent per level with thin `rule` guides, an `accent` dot on folders holding changes, and `M`/`A`/`D`/`R` letters on changed files. In both, the row of a file with something unsaved has an `attention` `dot` before its counts or its letter, and its tip says **Not saved** below the path; folders and worktrees have none. At the foot under a rule, `side_label("Worktrees")` (omitted when only one worktree exists) shows at most five 24 px rows before scrolling, with room kept in front for the working symbol, shown while an agent works there, worktree name, counts (omitted on errored worktrees), and the worktree folder (plus any error) in the tip; its order is frozen on open and changes only when a worktree comes or goes |
| `views::code::file` (`File`), `views::code::surface` (`Surface`) | The open file beside the files column: one element that paints the 20 px rows in sight in `mono` on `surface`, with right-aligned `faint` line numbers and syntax colours. **Changed** shows the changes with three lines around each: lines put in on `added_wash` with `+`, lines taken out with `−`, and a 28 px row for the lines hidden between, which opens on a click. **All files** shows every line, with a bar beside those that changed and a mark where lines were taken out. Markdown and plain text break their lines to fit, 40 px short of the right edge: the number and the sign stand on the first row of a line, its wash or bar on all of them. Code is not broken; a long line of it goes on past the edge and scrolls sideways. **Wrap lines** in the bar turns either around for the pane. Under the last change in **Changed**, a row names the next changed file with its `+n` and `−n`; a click on it, or F7 or **Next change** past the last change, leads there, and the files column scrolls only if that file's row is out of sight. While the pointer is over a line of a change in **Changed**, the words **Undo change** stand at the right edge of the first of its rows in sight, `code_row` high and `s14` from the edge, in `muted` and in `text` under the pointer, on `surface` with the wash of that row over it, so that a long line below them is not seen through. A click puts the lines of the base back. They stay as long as the pointer is on them, and are whole where the edge of the view cuts the row. There are none in **All files**, in a new file, nor while something is being selected. The file before stays until this one can be drawn, so a change of file never flashes. Never shows a blank page: centred copyable `muted` notices explain empty, deleted, missing, binary, not UTF-8, too-large, submodule, symlink, unreadable-name, gone-worktree, and Git-error states, `"Choose a file"` when a clean worktree has no file open, and `"Reading…"` only after 150 ms so quick reads do not flash. A click on a file gives its text the keyboard; one that opens with the pane or changes by itself never takes it. A click that selects nothing, or Enter, brings a caret to type at, and Escape puts it away. In an empty file a click on the notice, or Enter, brings it in the place of that, and until something is typed Escape brings the notice back. The caret is a steady line as wide as `caret` and as high as its row, drawn only while the text has the keyboard in the active window. What there is to know of unsaved text stands in one `notice` below the text, `s8` from the edges, so that nothing moves while somebody types: its words on the left, copyable, with a smaller `muted` line under them if there is more, and its actions as `link`s on the right, or below the words in a slim pane. Only the first of these is said: the file has changed on disk (**Keep mine**, **Use the new text**), it is gone (**Save it again**, **Copy it**, **Discard**, and small below the words that nobody else can read it once it is saved again, or why it could not be saved), it cannot be read (**Copy it**, **Discard**), it was not saved and why (**Try again**, a cross), it has unsaved changes in another pane (**Bring them here**), another program wrote into it while it was saved and where that is now, or why it could not be kept (a cross), a text was given up and is in “Not saved” until a day (**Copy it**, a cross), the lines of the last step have changed on disk, the text could not be stored for a restart, an older stored text cannot be read (a cross). While a choice is being done its actions are dimmed. A click on any gives the text the keyboard again. On Linux the file, its marks and the files column follow what is written in the open worktree. Not yet in Code: the same on macOS, how many changes there are between the bar's arrows, file/content search, go to file, the repository menu, more in the `…` menu than **Wrap lines**, branches without a worktree, and resizing the files column |
| `action`, `revision_stepper`, `revision_step` | A reader bar's icon-and-label action, such as Copy values; the revision being read between older and newer arrows, `latest` marked |
| `conversation_toggle`, `conversation_avatar`, `conversation_panel`, `conversation_card`, `conversation_header`, `agent_button`, `thread_divider`, `chat_day`, `thread_live`, `thread_latest`, `thread_event`, `thread_pill`, `thread_alert`, `message_sent`, `message_reply`, `message_changes`, `changed_chip`, `message_reference`, `message_meta`, `message_action`, `anchor`, `composer`, `composer_reference`, `composer_choice`, `attach_button`, `send_button`, `sending_spinner` | The one conversation, beside a document, a sheet and the code of a worktree only (a response, skill, policy, decision or recorded message has none; a conversation already recorded about a message still opens from Interactions, without a toggle). A `conversation_toggle` at the end of the reader's toolbar or header opens and closes it, taking none of the reader's width and covering none of its controls: a pill washed with the text (`wash`, `wash_strong` under the pointer and while open) holding a muted message icon and the word **Chat**, then a count of new replies in the accent or the agent's symbol while it works or needs you, with neither while open; while open, also before the first message, a `composer`-cornered card lifted over the reader's right side (`field` with a `line_strong` edge and the popover shadow), inset from the reader's edges, `conversation_wide` wide or `conversation_slim` in a pane narrower than `conversation_slim_pane` until its left edge is dragged, never narrower than `conversation_width` (beside a document or code, leaving at least `conversation_page_min` for the page without changing the stored width, and covering that pane on `surface` without a resize handle—cutting its rectangle out of the page so the page keeps its layout underneath—when the pane is narrower than `conversation_width + conversation_page_min`), headed **Chat**, the agent's name (about code, where others can be asked too, an `agent_button`: the name, cut with "…" where it has no room, and a muted chevron beside it, on `wash` under the pointer), and a button that puts it away; the thread, the newest at its foot (a centred `chat_day`, `thread_day` tall; an accent **New** line where the unread begin, which the thread opens scrolled to, at most `thread_new_at` of its height down; a `thread_pill` holding a `thread_event` line for a published revision; the person's messages on the right in a `bubble` on `selected` with what they refer to atop them (in a workbook a button that selects those cells again, about code one that goes back to the file and its lines, brightening to the text under the pointer), cut after four lines with **Show more**, any images they carry as thumbnails above the text that open full size over the window on a `ground` veil; an agent's reply as plain text across the card, named when it is not the agent the conversation is with, and under a reply that published a sheet revision `message_changes`: muted **Changed**, then a `changed_chip` for each place Agent Interface Core says it changed (`conversation_chip` tall, round-ended, a `line_strong` edge, `text_2`; `selected`, a `muted` edge and the text under the pointer) that selects those cells, the revision's own line then naming only the revision; under an answer about code the same for the files the agent says it changed, the first 12 of them, each named by the shortest end of its path that tells it from the others there and cut with "…" at the width of the card, then "and 88 more"; a dashed `attention` outline for a message not sent; under each message its state, or its time in the mono font, a check once Agent Interface Core has delivered the person's message, and **Copy** (a check once copied) while the pointer is over it, always under the latest reply and under the person's message when the thread ends with it; the agent's symbol, name and state at the foot while it works or needs you; scrolled more than `latest_away` from the end, a round button that goes back to the latest); a `thread_alert` when Agent Interface Core stops answering; and the message box (chips to choose who to ask when nobody is responsible or, about code, once the name in the header is pressed, the one who gets the message filled, a name wider than the card cut with "…", scrolling past `chooser_height`; a muted `composer_reference` line, an arrow down into the box then what the message refers to; about lines of a file with unsaved changes, below that **Save** as a `link` and in `message_meta` "to point at lines 40–52"; thumbnails of the images added, each with a button that removes it; then on one line, in a Document's conversation an `attach_button`, round like the send button, that adds pictures, the field, one line while empty, and `send_button`, a round button in the accent once there is something to send; once the message wraps, the field spans the box with the buttons under it until it is emptied, and grows to `writing_most` of the window, or what room the card has while keeping `thread_least` of the thread, before it scrolls; the box recessed on `panel` with a `line` edge, its edge the accent with a `focus_halo` ring while focused). Messages are Markdown, drawn by the reader's renderer with headings near the text's size |

## Agent Interface Core views

A pane can show a view instead of a terminal: an agent's card, Connections,
or the workspace view on Documents, Sheets, Code or Videos (`View::opens_in_pane`). Every
other view is a quick view of the status row alone.
An empty pane shows the new-pane chooser, the finder (`desktop/new_pane.rs`).
The pane is the prompt: at its top left an `accent_text` `›`, an accent
block cursor while nothing is typed (the only cursor then: the field's own
caret shows once there is text), and the hint "an agent, a document or a
sheet" in mono, `prompt` high. There is no card, no key row
and no caption. Under it, one listing in groups with `label` headings:
**OPEN** (the terminal), **VIEWS** (documents, sheets, code, videos) and **AGENTS**. Each
row, `entry_row` high: the prompt's `›` on the chosen row only, a mark (`>_`,
the document, sheet, code or film icon, the agent's symbol), the name in mono
(`entry_name` wide; views and the terminal in lower case, agents in their own
case), an agent's state in words (`accent_text` working, `attention_text`
needing you, `muted` otherwise, at least `entry_state` wide), what is live
there in `muted`, cut with an ellipsis, and its number key in a keycap. What
is live: the folder where the terminal starts with its branch; for documents
and sheets the count and the latest title ("12 documents · latest “…”"); for
an agent its direction now (its first active direction, read once each time
the finder shows), else its folder. The chosen row has the `selected` ground
and its name in `row_selected`. A new tab or pane is a draft until something
is chosen (`desktop/draft.rs`): its pane, like a saved empty pane, has the
`surface` ground, a dashed `line_strong` edge and the header **New tab** or
**New pane** with no folder, and the panel's tab list
ends with a dashed **New tab** row noting `choosing`, with no other tab
selected. A workspace without tabs says "Choose what to open first in <name>" over the prompt.
When **Start your orchestrator** appears above the prompt, Up from the
terminal selects it with an outline and an Enter hint. Down returns to the
terminal, which keeps the first number and the initial selection.
Without a profile the listing is the terminal and the tmux sessions; with a
verified profile connection it is the terminal, documents and sheets, the
agents that need the person or work (in the tree's order) and three of the
others (first any the tree lifts for a member that needs the person or works
or a running review, then those the person went to last, then the tree's
order). Number keys choose a row of that first listing. If Core stops
answering, **New pane** and **Attach session** explain that the app retries
automatically. Other failed profile checks point to **Settings → Profiles**.

Text searches every kind at once, each under its heading: views (documents
and sheets), documents, sheets, agents, the profile's connections
and the other sessions, the kind with the best answer first and five rows of a
kind, its heading noting "5 of N"; of agents, up to five offline ones follow up to
five that run, in each half one typed in full first, and the first row shown
places the kind; with nothing left it says "Nothing by that
name." A document or sheet row is its icon, its title, and "by" its author
with its age. Tab on a row that holds a group (Documents, Sheets) searches
inside it, and the prompt names the group in a chip;
inside Documents or Sheets the list is the newest 50 under a heading that
counts them ("N · newest first", or "N of M" for a search), and its last row
opens the whole view. Escape empties the prompt, then leaves the group. A chosen section, or
the document or sheet it opens on, opens once and is not saved with the pane. Each view lives in `desktop/views/` and follows its design board with its own
header (`view_header` for pane views, `quick_header` for quick views), controls
and list; pane views also draw a footer and have no generic pane header. A double
click in the top `pane_header` of a pane expands it, so controls there end a second
press (`keep_double_click`; the lead of `view_header_led` has it), else the pane
expands under them. The workspace view's pane has one bar (`view_bar` high): a grid
button that returns the pane to the chooser, then Documents and Sheets as
tabs; as a quick view (Decisions, Responses, Plans) the bar
names it and what waits there instead. Over a list, an opened document
or an opened workbook, the bar stays on the centred column; an opened document
or workbook elevates its controls onto the right end of that same bar (with no
second title or metadata row), and clicking the Documents or Sheets tab returns
to its list. An opened workbook also centres its grid and controls on that
column beside its optional conversation panel. A response reader keeps its own
toolbar as a second row under a full-width bar. Escape goes up one level,
and at a view's top level it does what the grid button does.
A view keeps its last data when Agent Interface Core stops answering and says so in a
band at the bottom.
The Responses filter offers the authors on the page while the roster loads.
When the roster is already available, configured agents and matching CLI
badges appear on the first page. Otherwise they join as the roster arrives.
If a roster read fails, including during a home move, the filter and CLI
badges keep using the last list.

Views follow five rules:

- **A view stays where it opened.** It never opens or takes over another pane
  by itself; only an explicit choice, such as ⌥-click in Team or a document
  chosen in a quick view, opens one.
- **List, then document, in the same view.** Choosing a skill or policy
  replaces the list with the reader (`views/reader.rs`): a `back_button` named
  after where it returns ("Skills", "Policies", "worker's brief"), the
  document's place in that list, **Copy**, a summary `info_card` and
  the rendered text. Esc goes back; `[` and `]` move through the list. Once
  the quick view is `quick_split` wide the list stays beside the reader instead.
- **One agent's things live in the agent view.** Its Skills, Policies and
  Usage are sections of the Agent view. The team-wide Skills and Policies
  views group entries by source or audience. The read-only **Runtime**
  shelf groups skills by origin and CLI and flags incomplete previews.
  Core serves only their names and descriptions: beside the quick view's
  list the chosen one shows its description and those notices, with no text
  to read or copy. The agent card shows **Will load**,
  **Suppressed** or **Not known** for the next start.
- **Read only, except where acting is the view's job.** Views only read unless
  acting is their job: Waiting on You submits answers; reader conversations and
  Sheets feedback send messages; Team and the Agent card
  start, resume, restart and stop agents, and the Agent card also removes them;
  Skills and Documents add the person's own skill folder or HTML file.
  Policies supports editing shared policies and browsing earlier versions.
  Reviews can stop a queued or running review. In Plans, **Resume** appears
  only for offline agents in **STOPPED**. **Decide** opens an outstanding
  decision linked to the agent's work.
  A Browser view of a held browser takes its window for the person and gives
  it back; what that loses stands above the button, never beside it or in a
  tooltip, so a low pane cuts the button before the words.
  Documents and Sheets share a revision with a connected profile; Connections
  and Access apply the person's own decisions to Agent Interface Core. Each shows what
  Agent Interface Core returns, a refusal and its reason included. When a home
  move interrupts a retry after a lost reply, the message says the earlier
  outcome is still unknown. Pinning and archiving
  Documents, Sheets and Responses is kept on this computer and changes nothing
  in Agent Interface Core.
- **Group, then list.** A list people browse is grouped: sections for what
  kind of thing it is, subgroups for where it comes from or who receives it,
  and one line per row. Descriptions belong in the reader, not the list.
  Team groups agents by lead: a card for each agent others answer to, itself
  first and those agents beneath it on a guide, the card that most needs a
  look first. A change of lead moves the row as the shared roster refreshes,
  even when the agent's state stays the same. Team, Access and the sidebar
  share the same list size limit so a large team can appear in all three.
  Swarms are short teams of an agent, and a person manages the
  agent, so a swarm and its agents stand under that agent in the navigation
  panel and in Activity, never in Team, Access or Plans. A row is a state, a name and a CLI; Resume sits on a stopped
  agent's row, the rest (its card, a new session, both ways to Restart, Stop) in the menu
  at the row's end, and what the row no longer spells out (state in words,
  what it waits on, tags, machine, folder) is the tip on its name. Stop, in a
  menu or on an agent's card, asks in its place: Stop agent or Keep. The
  question ends with its menu, or once the agent is no longer running.
  In Team and Plans, each agent's action and its answer share one line above
  the rows. The line stays with its profile. Its **×** dismisses both the
  pending message and any answer still to come. Here and on the agent's
  card, **Starting** and **Resuming** name the agent, and after ten seconds
  without an answer the line says that the start goes on, as does the status
  row's for a start from the agent menu. The line goes away
  once the agent runs or shows Core's reason if the CLI exits first.
  A refusal because the registration changed stays visible when the name
  disappears or another agent takes it. An action on the renamed agent
  replaces that same line.

Agent states always pair a shape with a colour, so they read without colour.
Core's states use five visual categories (`AgentState::from_runtime`):
attention (`waiting_for_human`, `blocked`), active (`busy`, `starting`), idle
(`idle`, `running`), offline (`offline`) and unknown. Labels preserve the difference between
blocked and waiting, and between starting and working. The active arc rotates,
a script's cursor blinks and a review's dot pulses; other indicators stay still.

## Recorded interactions

Interactions opens from the status row as a quick view, and only there. The agent list
shows logical sent/received counts, failed handoffs and retained activity. Its
native ledger groups one agent's messages by local hour. One shaped direction
arrow and the actor name communicate direction without relying on colour;
“You” uses the interface font while agent names use mono. The original has its
own selectable frame, separate from a later conversation.

The rail scrolls with the rows and uses their geometry. A message mark sits at
its row centre; collapsed runs contain each actual message mark and a bracket,
marks of one moment kept a step apart in order.
Labels hold time still. A silence of 15 minutes or more between rows, in any
window, takes a gap of `6 × √minutes`, capped at 160 px. Busy stretches
of at least two contiguous messages with one counterparty, or with members of
one running swarm, at most 15 minutes apart, form one run row: the arrow of its
direction (both ways when mixed), its newest time, the counterparty or the
swarm, how many messages with the newest preview, and Expand or Collapse. Its
messages show indented under it, without repeating a lone counterparty but
naming each member of a swarm. Moving to a message opens its run, and pressing
the open message's row again closes it. Explicit conversation entries form contiguous runs around
their recorded anchor; interleaved messages remain separate chronological rows.

State is observed context. Working, idle, blocked, offline and missing coverage
have distinct shapes; missing evidence never becomes idle. Quiet rows require
complete message coverage and no active message filter. Neither a quiet stretch
nor a state after a message is evidence of a cause or outcome.

Narrower than `quick_split`, the open message replaces the list with a way
back, named for the agent it returns to, or Decisions when opened from there. Time-window and counterparty controls use the
shared popover and segment components. New activity waits for an explicit click,
and the selected original stays open when filters hide its row. Peer pivots retain
the window and a stack of prior selections. A message has no Chat or Ask
action; a conversation row, or a link to a recorded conversation, opens it in
the native conversation panel, with retained drafts, explicit recipient roles
and stable message anchors. Loading, error, empty and stale states are distinct.

Interactions lifts in Activity's panel and keeps its place. Its header holds
the name, the way back to Decisions when opened from there, the time windows
(the exact span on hover) and refresh. At
`quick_split` wide, the agents (`quick_list`, searchable), the chosen agent's
messages and the open message are three columns. Over the messages, a bar
holds, after a pivot, the way back named for the agent it returns to, then the
agent's name, how many of the messages shown it sent and received
(once the first page of history has arrived, with a trailing + while the
window's history is not read in full; not while a message is open), newer
messages waiting (↑ and how many, since when on hover), the counterparty
(Anyone, or the one chosen, bounded, with a way to clear it) while there is
more than one or one is chosen (then also with a message open, and in a window
without its messages), and Both, Sent or Received; too narrow for one line,
the controls wrap whole. Narrower, the toolbar holds them by the same rules. Each agent is one
`interaction_agent` line: its symbol, its name, a warning icon when a message
of its was not delivered (how many on hover) and its latest time in mono;
its state, stale or retired too, is on hover.
A running swarm that spoke in the window sits under the agent that started it,
an `interaction_swarm` line: the users icon, in the accent while a member works,
its name, while closed the warning icon when a member's message was not
delivered (how many in all on hover), and its members' latest time. Pressing it
shows its members under it, and it stays open while one of them is chosen.
Finding a swarm or a member by name keeps the agent above it.
Those needing you come first, then those working, then the rest by latest
message; the first opens by itself. The messages narrow to `quick_messages`
while a message is open, and the agents step aside when the frame cannot also
give the message `quick_reader`; narrower than the messages and
`quick_reader`, the open message takes the view alone. A recorded conversation takes the open message's place,
its column or the whole view, and closing it brings the message back. A
message row holds the arrow, the time, the other party (with its running
swarm muted, a member named without the swarm's name, whole on hover), the
preview, which keeps that room, with its tags (preview only, the wait and the
kind Core recorded, when not a plain message; they are what the width cuts,
and stay on hover) wherever at least `interaction_preview` is left for it,
and the state, also
its accessible name: a check once
delivered, two once acknowledged, both only from recorded steps, a warning
with not delivered (only the icon when compact, the words on hover), and any
other state in words. Under `interaction_compact` of ledger width, groups keep
their newest time and count, and the rail narrows to `interaction_rail_compact`
without hour labels.

The open message has a `quick_header` line of its own: its time to the second
(the date, the offset and whether it was sent or received on hover), its place
in the list with the previous and next messages, copy and, beside the list,
close; alone in the view, the way back to the messages leads it. Under it come
the other party's running swarm, muted; the parties by name in `group_title`,
the other party a button that centres its messages, and the kind Core
recorded; the recorded links; notices; the whole retained text, wrapped and
selectable; the recorded delivery steps along one line, each short with its
time (in full, with the exact time, on hover); and Details, the record's exact
facts and attempts in a well.

Sizes live in the `interaction_*` tokens. Drawing primitives are in
`desktop/components/interactions.rs`; timeline geometry, row construction and
reader composition are separate modules under `desktop/views/interactions/`.
No view-specific colours or new font families are added. Native accessibility
exposes rows as named buttons with selected state, the rail as an image description,
and the window, direction and recipient controls as radio groups.

## Policies and Access

In Policies, **Edit** and **Versions** take the place of the open policy's
text, the list beside them (the whole reader when the quick view is narrow):
the header holds **Cancel** and an accent **Save**, and the text is edited in
a recessed mono well (`panel`, a `rule` edge, `popover` corners, `body`
text) that fills the pane and scrolls. Choosing another policy or audience with a changed
draft asks to discard it first. Versions are `card_row` high rows on a
`group_card` (time in a `version_when` column, author muted, **current** or
a quiet **Read**) that scroll; an earlier version offers **Restore** once
the current text is read, which opens the editor with its text. A
conflicting save keeps the draft and requires comparison with the current
text before another save. The open policy's file, size and built-in mark sit
at its quiet foot. A custom policy offers **Delete** there, an edited
built-in policy offers **Restore default**, and both ask for confirmation.
The audience menu hangs from **Given to** at the header's end, its sections
headed in a `menu_heading` and the chosen audience checked. The
`role:reviewer` notice explains that changes apply to new independent
reviews and reviewer sessions.

If the Access tabs are wider than the line below the title, they wrap whole
inside the same well. Access shares the agent list with Team and reads
the selected agent's own record separately. Even when the list refreshes
repeatedly, Access shows the agent's settings alongside newer grant warnings.
If a grant changes status while Access checks those settings, it checks
them again for the new status.
Hiding Access pauses its browser updates. On return, the latest agent list
and the browser list refresh in place, keeping the selection while the same
registration remains.

Access groups registered reviewers under **REVIEWERS**. For the selected
agent, **Manages** separates authority over other agents from the agent's
own access. Too narrow for the list beside the agent, the two take turns,
a `back_button` to **Agents** leading the agent's name; a bulk edit keeps
its list above the changes. If the sidebar leaves less room than the default
panel does in the smallest window, the name, restart button and machine
move to new lines as needed. Only a name longer than its own line gets an
ellipsis, with the full name on hover. At this width each card row keeps the
chevron beside its label and wraps the value and note below it.
Reopening Access after an edit waits for a list requested after the reply
before offering the role and reporting line for editing.
**CLI extras** and **Development Access** appear
independently when Core advertises them. Switches show saved choices. The text
below each extra describes the running session, with a badge for limited or
unverified support. Development Access lists read-only tool folders separately
from any added writable folders. The restart summary names pending changes.
What the agent's swarms begin with is a card of its own, **ITS NEW SWARMS**, as
the agent itself reaches nothing by it; its row, **Swarm access**, opens on a
sentence that says whom it is for, and adds with the forms that Folders and
GitHub have. Both settings have the names that Core's commands and documentation
use. With a Core that has the setting count for running swarms too, the card is
**ITS SWARMS**, and below the settings each running swarm has a line in the
shape of a `state_row`: a mark, its name, a word at the right and a sentence, as
far as Core says more. With nothing set, only swarms that still have something,
or may, are listed. An access that was taken away and is still there comes first
and is called **Revocation pending**, as everywhere in Access. The closed row
says the most pressing of the lines, warm and before what is set; in a pane too
narrow for the list it has a line of its own. No line has a control, as one
change counts for all. **Apply again** beside their heading does too, with a
sentence on what it does, and is there only while Core says it helps. Its last
part, **What a new member gets**, follows from the settings above it and is
empty until its button is pressed. The answer goes from what a member lacks to
what is not known to what it has. A mark leads each row, and a word or Core's
reason goes with every mark of something missing or unknown, so neither rests on
colour. Not known never looks like missing. Tools with one answer and one reason
share a row. An answer from before a change is dimmed and says so in place of
its age. A card with no row to show is not drawn. The Browsers tab draws as the
detail does: `group_card`s under uppercase headings (**NEEDS YOU**, then
**BROWSERS** with this machine's name), each open card's parts labelled in the
`access_label` column, and a quiet **New browser** after the cards. The new
browser card takes away an agent whose registration disappears or changes, chip
and choice, and keeps the others. A card too
narrow for `browser_lines` beside a label has them below it, and a line that is
too long for its card breaks: its buttons go below, whole. The GitHub
tab is two such cards, **ON GITHUB** and **GIT AUTHOR**, of rows drawn as the
agent's: a label in the `access_label` column, what it holds and a muted note,
opening in place one at a time. A step under way, a form, or a problem holds its
row open. A third card, **TOOLS ON THIS COMPUTER**, stands above them only while
Core names a tool that sandboxed agents here can't use for GitHub yet, on every
machine of the profile. Its heading says where and no more: each line is Core's
sentence as it is, whole, wrapped and selectable, with the page's warning mark,
and no word of ours says what is wrong. Where Core says that a restart is all
that is next, the line has **Restart the service** beside it, below it in a
narrow pane. While agents run here, or may, a question under the lines takes the
buttons' place: **Restart now** or **Not now**. The button says Restarting the
service…, then Checking this computer… until Core was asked again. After a
successful restart, Access ignores late roster failures from the restart
and shows the outage band if the new read fails. If the restart fails,
the card gives the command for a terminal, with Copy, even when the
service is down and no tool is listed.

## Independent reviews

Reviews appears in Fleet when the profile advertises `review_runs_v1`. The list is
one `group_card` of two-line rows: the repository, the outcome and its age, then
the commits, who asked and the reviewer in `muted`. A review opens in place of
the list, with a way back. Only queued and running reviews show **Stop**.
Choosing it replaces it with **Stop review** and **Keep**. A refusal, a
request still in progress and an unconfirmed stop each have distinct wording.

The outcome is a tag (`tag_with`) and always in words. `Tone::Done` is kept for
a completed review with a readable approval. `Attention` marks one that asks for
changes, failed, was lost, has no verdict, or has a state or verdict this version
does not know. Running is `Tag`, queued `Quiet` and stopped `Plain`. A finding is
an `info_card` with its severity as a tag, its title, its place in mono and its
body. Loading, error, empty and possibly out of date read differently. An empty
list of findings says "None recorded." When Core could only keep the reviewer's
last message, the tag reads "Completed, its answer could not be read" in
`Attention` without a finding count. The open review shows the reason, when
given, in an attention callout and the whole answer as selectable plain text.

## Opening scene

The first time the app opens, its face introduces it, as the website's hero
does: it laughs with both eyes open, looks right, looks left, and only then
winks, the left eye closing from an amber stroke into the white `>` while the
mouth lifts into the icon's smile. The wink is the last beat, never the first.
The name and its line rise while the face looks around. The face then settles:
it shrinks from `scene_mark` to `setup_mark` and rises to the top of the
first-run column over `scene_settle_ms`, while the name and tagline fade and
the first screen's title and line appear in their place, its body following.

`desktop/onboarding/scene.rs` holds the face's keyframes, which are the
website's (five seconds, `cubic-bezier(.45, 0, .2, 1)`, the bob in
`ease-in-out`), and the scene around them, both pure functions of time. The
tile is a gradient div; the closing eye and the mouth are strokes drawn on a
canvas as rows of round dots; the open eye is a quad with a glow.
`[motion]` places it (`scene_ms`, `scene_face_ms`, `scene_words_ms`,
`scene_handoff_ms`, `scene_settle_ms`), and its last frame matches
`packaging/icon/agent-interface.svg`.

Any key, a click or Skip (bottom left, with its `esc` keycap) jumps to the
handoff. Replay the opening appears at the bottom left of the first Terms
screen after the scene finishes. Interface size stays at the bottom right;
where the window has no room for it beside the column, it ends the column.

## First-run screens

First run and New profile share `components::setup_stage`. A column up to
`setup_column` (460) wide sits on the window gradient. Its top is
`max(titlebar + s12, (window height − setup_stage) / 2)` from the window's top,
also under a title bar the app draws itself on Linux. The face rests at
`setup_mark` (56) above a `setup_title` (22) and a muted `scene_line` (14).
The subtitle reserves two lines to keep the card in place as the words
change. Short windows scroll the entire column.

The raised card has 20 px of padding. Terms groups its three points in a
recessed well. Fields and the primary button are `setup_control` (36) tall.
The profile field shows its initial and the orchestrator field shows a bot.
The line of the Git name and email has its room from the start, empty until they are
read. Change opens the Git name and email fields. Runs in shows two tools per row
with a checked circle and accent border on the selection. More options sits
above Start and expands in place.

On a computer without a profile, a question comes before the name: "A new
profile, or one you have?" The new one is the main button and takes Return;
Join a profile from another machine is a secondary button as wide and as tall
under it, then one `meta` line says that joining takes a join code. The footer
holds Skip for now. The name screen that follows has Back with its `esc`
keycap at the bottom left, where the scene has Skip, until Continue is pressed.
Join shows the page of Settings › Profiles in the same shape: the stage has its
title and line, the card its fields under the label Join code, with Join as the
main button under them and Back in the footer, whose steps are Terms and
Profile alone, as a joined profile has its orchestrator. When Core's service
couldn't start and the join never began, Start again shows the folder and
selects the unused code so a new paste replaces it.
A joined profile that can't be opened yet has the
reason as the line, Try again as the button and Continue with terminals as a
text action.

While first run opens a profile of this computer, “Opening your profile…”
has a spinner in the card and Continue with terminals below it. On failure,
“Your profile can’t be opened yet” has the reason as its line and Try again
in place of the spinner.

While the window reads the library and saves the profile’s workspace, the
name or opening step keeps the keyboard. If saving fails,
“Your workspace couldn’t be saved” has Try again as the main button and
Skip for now below it. The orchestrator step waits for the save.

The question, the name and Join pages in first run, the orchestrator's choices and
every page there for what is missing or didn't work, such as Install Git, work by keyboard alone
(`components::Stops`). Tab and Shift+Tab reach every button and field in the
order they stand, Interface size last, and stay on the screen; what they land
on scrolls into view and has a `focus_ring` in `focus`, on an accent
button in `on_accent`, as `focus` is the accent too. The ring is drawn over the
control's edge, so nothing moves as it comes and goes; around a switch, and text or
a theme card that has no frame of its own, it stands a step outside, and in a
row that fills its card from edge to edge a little inside. Return presses what has
the keys, else the main button. Pressed for the main button, before Tab has
reached one, it asks for no second check while one runs, but still installs. On
a button that has the keys it does what a click does, also then. Esc is Back
where there is one, and never gives a running join up. A key still held from
the screen before does nothing, a held Space included where a button has the
keys.

On the name step, Tab reaches Add when Git settings are missing. Add puts
the keys in the Git name, followed by the email. Return in any field or
after a click beside the card presses Continue or Try again. Tab reaches
the way out just after that button.

On the orchestrator's step, Tab reaches the tool cards, including Install,
the choices under More options when open, the sandbox help and Skip for now.
Up and Down still pick a tool. Return in the name presses the main button,
in My own it starts a line, and on a switch it changes only that switch.
After a click beside the card, the arrows and Return still work in the
guide. Install keeps the keys on its card through Installing and Try again.
In Earlier setups, Tab reaches each saved start, its actions once opened,
and the toolbar. Above Forget this request, a note warns that the request may
already have run. Escape returns to the name without acting on the selection.

During sign-in, Tab reaches the links and buttons in reading order. Up
and Down choose a plan even on Cancel. Return presses the focused button.
Select All and Copy still work on the sign-in text after Tab reaches a button.
Type the code instead brings the field into view and gives it the keys.
Even outside the card, Escape closes the field first, then cancels sign-in
on a separate press.

Terms works the same way, the two links in its sentence included: Return opens
the page there and accepts nothing. Return is Accept only where Accept shows:
at the choice about an earlier library it presses nothing until Tab has reached
a button, so no folder is ever moved by Return alone. Esc goes back to that
choice, but not while saving.

Return presses the main button also where a low window has it below the edge.
What comes of it, on Terms and on the orchestrator's screen, then scrolls into view
with the button, by the least distance, and stays there while the button works. A
person who scrolls away is left where they are until the next press or result.
A sign-in code picked up from the clipboard scrolls into view there so too, with
Send code, and after the sign-in the screen is back where it stood.

In Settings, a machine whose one profile nobody used has an offer over the
Join page's fields: a sentence and a secondary button ending in "…". It turns
into a title, what goes with the sign-ins it takes along, a Danger button and
Keep it. While the removal runs one
line says so and nothing leaves the page, and Join and Back are drawn as not ready;
then one line says where the folder lies. Why a removal didn't go through stands right under
its buttons, in the attention colour. Where an open terminal, or Core being busy
with the profile, is all that stands in the way, the offer's place has one sentence
that says so and a secondary Look again, not ready while it looks.

A divider separates the footer from the form. The first-run footer tracks
Terms, Profile and Orchestrator with checks for completed steps, an accent
ring and dot for the current step and empty rings for later steps. The
opposite end holds Quit or Skip for now. New profile tracks just Profile
and Orchestrator with Cancel or Skip for now.

Where Agent Interface Core's service doesn't find a tool that is installed, one
sentence under the tool cards says so, then on `field` where to run the command
and two of them, each with when it is the right one and Copy. Check tools again
stands below.

Errors are `meta` in `attention_text` under the button. Why an install, a start
or a join failed, a stopped Core can't be started from a workspace, or a
profile can't be made or opened, has Copy under it
(`components::copy_reason`), or Copy the reason by the buttons where it is the line
under the title. It is no selection, as the
page's fields and buttons have the keys; only in the notice of a stopped Core
Tab goes on to it from Try again. What the Join page asks of a field has
none, nor has a join that was denied, lapsed or cancelled. On the Join page the
reason Core gives for not taking a join on yet is no error: it is `muted` until
the person cancels. What this computer lacks for the sandbox shows under the
orchestrator's button as the step loads: one sentence, then on `field` the
title and reason of each thing in Agent Interface Core's own words, its one
command in the mono font with Copy, wrapped and never shortened, each `&&` at the
start of a line, and what to do after it. The button is Copy the command until the command was copied, there or
with Copy, then Check again. From the copy to the next check the sentence, in `text`, says Copied and
what to do after it, since the end of `field` can be below the window's edge;
not while Run without a sandbox is on, as the button starts the agent then.
Without a command the button is Check again from the start.
Until the answer is there it is Checking this computer…. When only the service
has to restart, the button is Restart the service; where agents run, the sentence says so first and
the button is Restart now, with Not now as a text action. Where Agent Interface
Core can't sandbox an agent and doesn't say what is missing, or a restart didn't
help, it is one sentence with Check again as the button, and How to fix it and
Details as text actions under the sentence.
One of them opens at a time, as `meta` on `field`: the commands to run, each with Copy,
or the reason in the mono font. After a refused start the button is Try again, and
Agent Interface Core's reason stands on `field` right under the sentence, in its own
words, as they say what to do; only How to fix it opens under it. Without a reason
there is no `field`. Where nothing else is found, but the service names a tool it
finds no version of, that tool may be why, or not. So what Agent Interface Core says
to do about each such tool stands on a `field` below the reason, in place of How to
fix it, and no word of ours names a cause. The button is Restart the service where
that is all that each of them asks for, with the question first as above. Otherwise
it is Check again once, then Try again, so that a start is never out of reach. After
a restart the button starts the agent, whatever is still named. Where Agent Interface
Core says with the refusal that a tool is in the way, on a computer that can make a
sandbox, the sentence is: A tool that agents need in the sandbox is missing or can't
be used as installed, so NAME didn't start. How to fix it is gone then, and so is Run
without a sandbox, also after a restart, until a choice changes. Everything else stays
as after any refusal. Where Agent Interface Core isn't running the
profile, one sentence says that and its reason stands on `field` in its own words,
in place of all of these, with Check again as the button. Where Agent Interface Core
takes that choice, the switch Run without a sandbox comes last in all but that
one, and is not there while Git is among what is missing. It is always off at first,
with what it allows under it; while it is on, the button says Start NAME without
a sandbox. It holds for that one start. Changing any choice clears the refusal
and the switch.

The joined page of Join, in Settings and in first run, shows the same help under
Open NAME, which stays the main button. Nothing that is missing, being checked or
unknown holds it; only while the service restarts from this page is it off, and
ready again once that ended, well or not. So the help has its
own Secondary button under it, Check again or Restart the service, and Copy stays
beside the command. In Settings its sentence and buttons stand left, as Open
does; in first run they are centred. There is no Run without a sandbox, as
nothing starts there. Where nothing is known to be missing, the page says nothing of it.

Add agent's form shows that help too, under Start NAME and Cancel, standing left,
with its own Secondary button and no Run without a sandbox. As with Open, only a
restart of the service from there holds Start. The help is about this computer:
with another machine chosen it is gone, but for a restart under way, which holds a
start there as well. Where Agent Interface Core refused a start on this computer,
the page that says NAME didn't start asks the computer again and shows the help
under Try again and Back, below Core's reason, without saying that it was the
reason; there the restart holds Try again. A start that failed otherwise shows none.
Try again brings the form back as it was filled in, unless what came of the start
isn't known: it then asks about that same start.
Where an agent on another machine has the name of one to start on this computer, a
line under Name says so, `muted`, or `attention_text` while that machine is offline;
Start stays open.

When
something needs the person, the same shape holds the screen for it: under
"Install tmux to continue" (or Git, or both) one button, Install tmux (Try
again after a failed install), with Check again and, where terminals still work, Continue
with terminals as text actions; or
"Agents can't start yet" with Try again, Continue with terminals and Details,
whose reason is `meta` in the mono font on `field`. Where the service runs and only
doesn't serve the profile, the line under the title is that reason. When Core
reports an update or restart, its message goes on that line or under the name
form's Try again button. Join shows it as a quiet note while it keeps trying.
While a click has a stopped Core
start its service, "Starting Agent Interface Core" has one line and a spinner, as a
joined profile that is being opened. Without Agent Interface Core,
"Agent Interface Core isn't installed" has Continue with terminals as its button and
Check again as a text action. Where the app brings its own tmux and it can't be used,
nobody is asked to install one: "Terminals can't start yet" has only Try again, which
says Checking and turns while it looks, and under it the reason in `attention_text`.
With Homebrew there, and unless the disk is full, `brew install tmux` stands below on
`field` with Copy. Git, if it is missing too, has its screen after that.

When the orchestrator's pane opens, the card expands toward the focused pane
as the stage fades over `reveal_ms`. The navigation panel eases in from 24 px
to the left. New profile, from the menu,
shows the same screens across the content area of one workspace: the one it was
opened from, then the one it makes. Other workspaces show as they are.

## Interaction patterns

- Right-click opens options for a tab, the workspace block or a slot. On
  hover a tab shows its pin and close buttons, or on a pinned tab its unpin
  button.
- Double-click renames the selected tab or the workspace in place; the status
  row shows the editing keys.
- Command-K opens Jump: tabs, attached panes, agents and commands across every
  workspace, found by parts of words in any order, the best first in each group;
  Up and Down move, Enter goes, Escape closes. An offline agent is there only
  once something is typed, after all that run.
- Command-F (Ctrl+Shift+F on Linux) opens the find bar over the top right of the
  chosen terminal (`terminal/find.rs`): a `menu` frame with a field, which says
  `2 of 7` or **Not found**, and the buttons for the place above, the one below and
  Close. It lies over the terminal, whose size stays. The place shown is the
  terminal's own selection and stays when Escape closes it. Where it can't be
  scrolled out from under the bar, the bar moves to the foot. A pane header that shows
  on hover stays away while the bar is open.
- In an open Document it opens the same bar (`find_bar.rs`), in a row of its own above
  the page, as a place in the first lines can't be scrolled out from under it. It says
  only **Not found**, and Enter goes down the page.
- In a file open in Code it is in such a row too (`views/code/find.rs`). It counts the
  places as in a terminal, and Enter goes down the file. A fold that hides the place
  opens.
- Drag the panel's right edge or the gap between panes to resize; sizes are
  saved when the drag ends.
- Settings (Command-comma or the switcher's gear) apply at once to every
  window and are saved in `~/.config/agent-interface/settings.toml`.
  The page list and grouped cards use the panel colour on the lifted surface.
  A rule separates the page title from its scrolling content. Appearance shows
  up to five miniature windows per row, grouped by the resolved theme type.
  Every page works by keyboard, as first run does: Tab and Shift+Tab go through
  the list of pages, Close and the page, and stay in Settings. Return and Space
  press what has the keys, which stay there. An open menu keeps Tab to itself.
  Esc closes it before anything else and gives the keys back to its button. While an input method is composing, Tab is its own. The theme's text takes Tab as its indent;
  Shift+Tab leaves it. Only the order of the status row needs the pointer.

**Installing a missing CLI.** In Add an account, a CLI the picked machine lacks
keeps its row at full strength where Core can install it there, with **Install**
at the end of the row, or as the card's main button where the dialog was opened
for that CLI. While it runs the row says so and has no button; after a failure it
says why, with the installer's last lines in the mono font, and **Try again**.
One line under the rows says what Install reaches. Once the CLI is there it is
the one chosen. A CLI that can't be signed in to for another reason stays dimmed.

**Choosing a plan during sign-in.** When an account has more than one plan,
the sign-in dialog asks after the code, on the same card, headed **Choose a
plan**, with one sentence and the plans as rows to choose from: a circle,
checked in `accent_text` with a `focus` border on the chosen one, `muted` with
`line_strong` on the rest, `hover` under the pointer. A label is plain text
that wraps, its circle level with the first line, and is never cut. The list
scrolls within the card, at most `sign_in_plans` high: three plans of two lines
each stand whole, and **Continue**, **Cancel** and the line that says a plan
can't be used stay in sight. While the question stands, the code field, the
clipboard offer, **Enter code**, **Copy address** and **Open the page again** are gone, and
nothing opens the browser. The three steps are gone too, since with them Cancel
would be out of sight in New profile in a new window, and so is the box with the
account's name, which gives its room to the plans: when an account is signed in
to again, the sentence names it instead.
Nothing is chosen beforehand: **Continue** is dimmed until a plan is. Up and
Down move the choice, Enter continues, Escape cancels.

## Icons

A curated subset of [Lucide](https://lucide.dev) 0.460.0 (ISC licence,
`crates/app/assets/icons/LICENSE-lucide`), plus this project's `agent-arc`,
`agent-play`, `eye` and `step-check` shapes. To add one, copy its SVG from the same Lucide release into
`crates/app/assets/icons/` and add its name to `icons!` in `desktop/icons.rs`
(and to `WORKSPACE` if workspaces may choose it).

## Handing over a design

A new direction is quickest to implement when it is expressed in these terms:
token values per theme (new tokens named with their role), components with
their states, and screens of the main window, menus, empty states and each
Settings page. Values that already have a token should reuse its name.
