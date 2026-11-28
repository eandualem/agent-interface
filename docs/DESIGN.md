# Design language

The native app's look is called **Quiet Instrument**: a calm, dark-first
workspace where the terminals are the focus, state is shown by shape before
colour, and the chrome stays out of the way. This page explains how the look
is built, where each part lives, and how to change it.

## Where the design lives

| What | File | Change it to… |
| --- | --- | --- |
| Every colour, size, radius, type style and timing | [`crates/app/assets/design/tokens.toml`](../crates/app/assets/design/tokens.toml) | restyle the app without touching Rust |
| The bundled themes | [`crates/app/assets/themes/`](../crates/app/assets/themes/) | change or add a shipped theme |
| Theme files, the editor and VS Code import | `desktop/themes.rs`, `desktop/theme_editor.rs` | change how themes are read |
| The typed loader and its checks | `crates/app/src/desktop/design.rs` | add a new token |
| Shared pieces (rows, buttons, keycaps, menus, agent symbols…) | `crates/app/src/desktop/components.rs` | change how a component is built |
| The navigation panel | `desktop/sidebar.rs` | rearrange the panel |
| Pane cards, headers, the empty pane | `desktop/pane_cards.rs` | change the panes |
| Content area, empty states, popover placement | `desktop/frame.rs` | change empty states or where popovers open |
| The status row | `desktop/status.rs` | change the bottom row |
| Tab, workspace and icon menus | `desktop/menus.rs` | change menus |
| Jump (Command-K) | `desktop/jump.rs` | change search results |
| The Settings window | `desktop/settings_window.rs` | change Settings pages |
| The opening scene | `desktop/onboarding/scene.rs` | change the first-run scene |
| Icons | `crates/app/assets/icons/`, listed in `desktop/icons.rs` | add an icon |

**The rule:** views use tokens and components, never their own values. A
colour, pixel size, radius or font in a view is a bug: add or reuse a token
instead. Tests check that the bundled `tokens.toml` is complete and well
formed, so a missing or misspelt token fails the build's tests rather than
the app.

### Changing the look

1. Edit `tokens.toml`. Colours are `#rrggbb` or `#rrggbbaa`; sizes are pixels.
2. Run `cargo test -p agent-interface-app design` to check the file.
3. Run the app. Every window uses the new values.

### Adding a token

Add it to `tokens.toml` with a comment saying where it is used, add the field
to its group in `design.rs` (the `group!` lists are in the same order as the
file), then use it from a component or view.

### Adding a component

Write it in `components.rs` from tokens only, document it in the table below,
and use it from the views. Prefer extending an existing component to drawing
a similar one in a view.

## Window layout

```text
┌───────────────────────┬──────────────────────────────────────────────────┐
│ ● ● ●                  │ ╭──────────────────╮ ╭────────────────────────╮  │  titlebar 44
│ ┌──┐ Workspace     ⌃⌄ │ │ ▸ zsh  ~/project 1│ │ git  develop         2 │  │  pane header 28
│ └──┘ 3 tabs            │ │                  │ ╰────────────────────────╯  │
│ [⌕ Jump to…      ⌘K ]  │ │   focused pane   │ ╭────────────────────────╮  │  pane gap 6
│ TABS               +   │ │   (accent ring)  │ │ ⚙ builder  ▸ working 3 │  │
│ 1 native-app      ▣   │ │                  │ │   dimmed when unfocused│  │
│ 2 roster      ●   ▥   │ ╰──────────────────╯ ╰────────────────────────╯  │
│ ─────────────────────  │                                                  │
│ AGENTS      2 need you │                                                  │
│ ! reviewer      roster │                                                  │
│ ◔ builder   native-app │                                                  │
│ ─────────────────────  │                                                  │
│ [◆][★][⌂] 4      [≡]   │                                                  │  switcher 52
├────────────────────────┴──────────────────────────────────────────────────┤
│ Workspace › native-app › pane 1 of 3   ⌘D split  ⌘⇧D below   shown ● Saved │  status 26
└────────────────────────────────────────────────────────────────────────────┘
   panel 232 (drag 140–600)
```

- **Panel** (`sidebar.rs`): titlebar strip with the window controls, the
  workspace block (icon tile, name, tab count, chooser), the jump field, the
  tab list, the agents section (when the active workspace's profile has a
  roster to show) and the workspace switcher with Settings. Its right edge drags to resize.
- **Content** (`frame.rs`, `pane_cards.rs`): panes as rounded cards on the
  window's `ground`, separated by `pane_gap`, which is also the resize handle.
  The focused card has a `focus` border and a `focus_halo` glow; the others
  have an `edge` border and their content dimmed to `pane_dim`. A pane whose
  agent needs you has an `attention` border.
- **Pane header**: what runs there, where, and the pane's number. Settings can
  show it always, only on hover (overlaid), or never.
- **Status row** (`status.rs`): breadcrumb on the left, the current mode's keys
  as keycaps in the centre, the agents toggle and the saved state on the right.
  A failed save shows its error with Retry saving and Discard.
- **Popovers** (`frame.rs`): menus and Jump open where they were invoked, over
  everything, and close on Escape or a click outside.

## Colour tokens

The built-in themes define the same names (`[color.dark]`, `[color.light]` in
`tokens.toml`). Views read the theme in use through `design::colors()`, and
every other token through `design::tokens()`, so any theme can change them.

| Token | Role |
| --- | --- |
| `ground` | Window, behind and between the panes |
| `panel` | Panel, status row, Settings navigation |
| `surface` | Panes and Settings pages |
| `field` | Inputs, keycaps, popovers |
| `hover` | Row and button hover |
| `selected` | Selected row, menu highlight |
| `line`, `line_strong` | Hairlines and rules; field and keycap borders |
| `edge` | Unfocused pane border |
| `text`, `text_2` | Body and selected text; unselected rows and pane titles |
| `muted` | Labels, meta, inactive icons |
| `faint` | Shapes only (idle ring, thumbnails), never text |
| `accent`, `accent_text`, `on_accent`, `accent_soft` | Selection, working and focus; as text; text on an accent fill; tint fills |
| `focus`, `focus_halo` | Focused pane border and focus rings; glow around the focused pane |
| `attention`, `attention_text`, `on_attention`, `attention_soft` | Needs you, destructive actions, errors |
| `ok` | Saved light, connected |
| `info`, `violet`, `green` | Inbound events and cache reads; cache writes; output tokens (Backbone views) |
| `shadow` | Popover shadow |
| `mark_from`, `mark_to`, `mark_edge`, `mark_glyph`, `mark_eye`, `mark_glow` | The app mark in the opening scene: its tile's gradient and hairline, the closed eye and mouth, the open eyes and the cursor eye's glow. The same in both themes, like the icon |
| `pane_dim` | Opacity of unfocused panes' content |

Terminal defaults per theme (`[terminal.dark]`, `[terminal.light]`): the
default text, background and cursor colours, the selection's background and
text (`selection`, `selection_text`) and the 16 ANSI colours. The light
terminal and native readers share a warm off-white background. Darker neutral
gaps and borders separate the panes; an amber outline identifies the focused
pane. Dark keeps Ghostty's
defaults; light is Tomorrow, darkened to pass 4.5:1.

## Themes

Besides the built-in Dark and Light, the app ships twelve themes as JSON in
`crates/app/assets/themes/`, and people add their own in
`agent-interface/themes/` beside the settings file (Settings › Appearance ›
Customize, or Import VS Code theme). A theme names the theme it `extends` and
sets any tokens it changes, using the group and token names in this page:

```jsonc
{
  "name": "Night Shift",
  "extends": "dark",              // "dark", "light", or another theme's id
  "color": { "accent": "#7aa2f7", "focus": "#7aa2f773" },
  "terminal": { "background": "#16161e", "cursor": "#7aa2f7" },
  "font": { "ui": "Inter", "mono": "JetBrains Mono" },
  "text": { "row": { "size": 14 } },
  "radius": { "pane": 4 }
}
```

- Anything left out comes from the extended theme; `type` (`"dark"` or
  `"light"`) is inherited too and tells web views and window captions which
  kind of theme it is.
- Comments and trailing commas are allowed. Colours are `#rrggbb` or
  `#rrggbbaa`; numbers are pixels, weights 100 to 900, and `pane_dim` an
  opacity. `terminal.palette` lists all 16 colours.
- The terminal text size and the interface size stay in Settings, so
  `font.terminal_size` is not a theme setting; `font.mono` applies on every
  system.
- An unknown or malformed token is refused with its line and column. A theme
  that cannot be read leaves Dark in use, and Settings says why.

The file's id is its name without `.json`: lowercase letters, digits and
hyphens. Each applied theme stays in memory until the app quits, so the views
keep plain references to its tokens; applying the same theme again reuses it.

**Importing from VS Code** reads a colour theme's `colors` map: editor and side
bar backgrounds become `surface` and `panel`, list hover and selection become
`hover` and `selected`, the first visible highlight among badge, progress
bar, button, focus border and link becomes the accent, error colours become
`attention`, and `terminal.*` keys set the terminal colours. Tints the app
needs and VS Code has no key for are made from those colours, and colours it
leaves out keep Dark's or Light's. Syntax colours (`tokenColors`) have no
place in the app. A theme file's `include`d parents are read first, and a
theme that does not say whether it is light is judged by its editor
background. Settings also offers the theme chosen in VS Code directly: it
reads `workbench.colorTheme` from VS Code's user settings and finds that
theme among the installed and built-in extensions. The result is a full
theme file to adjust in the editor.

**The bundled themes** were made the same way, from each project's own VS Code
theme or published palette (Dracula, One Dark Pro, Tokyo Night, Catppuccin
Mocha and Latte, Nord, Gruvbox, Solarized Dark and Light, GitHub Dark and
Light, One Light), with an accent chosen where the original's buttons are
grey. Their sources and MIT licences are listed in
[`packaging/extra-notices.txt`](../packaging/extra-notices.txt).

## Type

`[font]`: `ui` (the platform interface font), `mono` (keys, numbers,
terminals on macOS), `mono_linux` (DejaVu Sans Mono for Linux), and the default terminal size. `[text.*]` styles, each a size and
weight, applied with `components::text`:

| Style | Use |
| --- | --- |
| `page_title` | Settings page titles |
| `workspace` | Workspace name in the panel |
| `row`, `row_selected` | Rows and menus; the selected row |
| `status` | Status row, pane headers |
| `meta` | Secondary details on rows |
| `label` | Uppercase section labels (TABS, AGENTS) |
| `key` | Keycaps and numbers, in `mono` |
| `empty_title`, `body` | Empty and error states; explanatory text |
| `figure` | The headline number in a view |
| `card_title`, `step_key`, `step_mark` | A plan's title on its card; DONE or NOW atop a step in an opened plan; the `!` in a waiting step's mark |
| `scene_title`, `scene_line` | The app's name and the line beneath it in the opening scene, then every first-run screen's title and line |

## Spacing, radii and sizes

- `[space]`: a 2 px scale named by value (`s2` … `s24`). Views use these names.
- `[radius]`: by use — `key`, `icon_button`, `menu_item`, `row`, `slot`,
  `pane`, `popover`, `pill`.
- `[size]`: every component dimension, from `titlebar` and `panel_width` to
  `row`, `pane_header`, `status_row`, `slot`, `keycap`, `hairline` and the
  Settings window. Each is commented in `tokens.toml`.

## Components

All in `components.rs`; each takes its look from the tokens.

| Component | Anatomy and states |
| --- | --- |
| `row` | Rounded row; `selected` fill when selected, `hover` fill on hover |
| `section` | Uppercase label with an optional trailing control |
| `icon`, `icon_button` | Lucide icon in one colour; square button, `selected` fill on hover |
| `keycap`, `key_hint` | A key in a cap (status row, Jump field); a key at a row's end |
| `button` | `Primary` (accent fill), `Secondary` (field with border), `Danger` (attention text) |
| `dot` | Small filled mark: needs you on tabs and slots, the saved light |
| `switch` | On and off: an `accent` track with the knob at its end when on, `line_strong` when off |
| `profile_mark` | A profile's first letter on a neutral rounded square |
| `menu`, `menu_item`, `menu_heading`, `menu_rule` | Popover frame on `field` with shadow; item with mark slot, label and key; uppercase heading; rule |
| `agent_symbol` | Needs you: filled `attention` circle with "!". Working/starting: rotating `accent` arc with a play mark (`motion.spinner_ms` per turn). Idle: `faint` ring. Unknown: dashed `muted` ring with "?" |
| `minimap` | A tab's layout thumbnail: one frame, split once, or split twice |
| `empty_tile`, `empty_state` | Icon tile, title, explanation and actions, centred |
| `field_frame` | Text field frame, `accent` border when focused |
| `view_heading`, `view_toolbar`, `view_footer` | A view's uppercase section label with a note; its control row; its bottom row of keys and a note |
| `chip`, `segments`, `segment` | Filter pill, filled when on; a segmented control's frame and its choices |
| `meter`, `stacked_meter`, `legend` | A bar filled to a share; a bar split by shares; a swatch, label and value |
| `badge` | Small mono label, such as an agent's CLI |
| `machine_tag` | Another machine an agent runs on: `server` icon and name on `field` with a `line_strong` border; `attention_text` and `name · offline` when that machine is offline or gone, with its last-seen time as the tooltip |
| `glance_counts` | What an agent's row counts of everything under it, open or folded: running reviews (a still ring and dot), agents in its swarms (`users`), browsers (`globe`, no number for one). `accent_text` while it runs, `attention_text` when it needs the person, `muted` otherwise; zero items are not drawn |
| `review_symbol` | A review run: running turns like a working `agent_symbol` with a dot at its centre; queued is a still `faint` ring and dot |
| `view_choice` | A row of the new-pane views list: icon tile, label, description, scope |
| `fact` | A label and value, one line of an agent's card |
| `tool_card` | An agent tool to pick, for a profile's first agent and for Add agent alike: a radio mark (a turning arc while it installs), the name in `row_selected` and its state in `meta` (for an agent, whether it starts signed in or asks to sign in), `attention` when it needs the person; selected, the accent tint and ring. Callers add the click and any Install or Update |
| `choice_button`, `filter_frame`, `choice_frame`, `choice_key`, `hint_bar` | The chooser's two buttons, filter, selectable row with its ring, number key and centred key row |
| `view_header`, `back_button`, `pill`, `info_card` | A view's 28 px header; the reading view's way back; a tag; a summary panel |
| `agent_mark`, `machine_chip`, `note_footer` | An agent's upper-case initial on a round tint from its name (`access_mark`, `access_mark_large`); the machine a grant is on, a server icon and its name in a mono badge; a view's bottom row with a note on the left and a mono note, such as the matching command, on the right |
| `tag` with `Tone` | How something is delivered: `Plain` for `all` and plain facts, `Tag` in the accent tint for a tag, `Quiet` outline for a direct assignment; a record's state: `Tag` for active, `Attention` for waiting on the person, `Done` for complete |
| `grouped_page`, `group_title`, `group_label`, `group_card`, `group_row`, `group_note` | How a view lays out a list people browse: a padded page with a centred column no wider than `grouped_width`; a major section's title (`group_title` text) and one line saying what it holds; a subgroup's label, which may be a `tag`; rows on a rounded `panel` card, one line each, `group_row` tall, separated by hairlines, with a name, meta on the right and a chevron; a quiet line for what a section does not list |
| `number_tile` | A round tile with a position, such as a policy's place in a brief |
| `done_symbol`, `live_note` | A finished record's `ok` ring with a check; the header's "live from Agent Backbone" note |
| `record_row`, `question_row` | An update on a `group_card`: state mark, mono author (`record_who` wide), summary, state `tag`, age (`record_age`) and chevron; an answer: a `?` tile, the question over who answered and how the answer begins, an optional tag, age and chevron, `question_row` tall |
| `shelf`, `shelf_card`, `pin_button` | Documents and workbooks three to a line: a file tile, tags and a pin (in the accent while pinned), the title on up to two lines, author, age and size; at least `shelf_card` tall. Pinned cards lead in their own **Pinned** group |
| `reader_column`, `reader_label`, `reader_section`, `callout`, `notice`, `reference`, `link` | A record reader's centred column (`reader_width`); an uppercase label; a labelled section with its label in a `reader_label` column under a hairline; a tinted block (`Attention` for what waits on the person, `Follows` for what follows an answer); a notice such as a correction with its action; an authored link on one `reference_row` line, its title and where it leads on the right; accent text that acts |
| `plan_card`, `plan_step`, `step_dot`, `plan_link`, `waits_tag` with `Step` | One agent's plan on the list, ringed when selected: steps on one track (`plan_step` tall) joined by `plan_link` lines, each with its `step_dot` (`ok` check done, the turning arc now, a faint ring ahead, `!` on `attention` while it waits); under it, what a step waits on as "**who** · what → step" |
| `plan_node`, `plan_edge` | An opened plan's graph: a `plan_node_width` × `plan_node_height` node per step with its key (DONE, NOW, NEXT, THEN, WAITS) and name on up to two lines, `plan_column` apart, joined by `plan_edge` arrows (`muted` after a finished step, `faint` ahead) |
| `action`, `revision_stepper`, `revision_step` | A reader bar's icon-and-label action, such as Copy values; the revision being read between older and newer arrows, `latest` marked |
| `conversation_pill`, `conversation_avatar`, `conversation_panel`, `conversation_card`, `conversation_header`, `thread_divider`, `thread_event`, `thread_pill`, `thread_alert`, `message_sent`, `message_reply`, `message_reference`, `message_meta`, `message_action`, `anchor`, `composer`, `composer_reference`, `composer_choice`, `send_button`, `sending_spinner` | The one conversation beside every reader. Closed: a `conversation_pill` at the end of the reader's toolbar or header, taking none of the reader's width and covering none of its controls, with the agent's `conversation_avatar` (its initial on a tint from its name) and name, then an accent count of new replies or the agent's symbol while it works or needs you; an opened plan step keeps its card, with the pill beside it. Open: a `card`-cornered card inset from the reader, at least `conversation_width` wide, with the agent atop it and a button that minimizes it; the thread (a centred day; an accent **new** divider; a `thread_pill` for a published revision and a `thread_event` line for a plan step; the person's messages on the right in a `bubble` on `selected` with an `icon_button` tail and what they refer to atop them, cut after six lines with **Show more**; an agent's reply as plain text across the card, named when it is not the agent the conversation is with; a dashed `attention` outline for a message not sent; under each message its state, or its time and **Copy** (a check once copied) while the pointer is over it, always under the latest reply); a `thread_alert` when Backbone stops answering; and the message box (chips to choose who to ask when nobody is responsible, scrolling past `chooser_height`; a `composer_reference` for what the message refers to; the field; `send_button`, in the accent once there is something to send; a focus ring in the accent). Messages are Markdown, drawn by the reader's renderer with headings near the text's size |
| `tag_card` | A tag on the left (`tag_card_label` wide) with how many agents carry it; labelled lines of mono names on the right (agents, skills, policies), a dash when empty; `panel` fill for `all` |

## Backbone views

A pane can show a view instead of a terminal.
An empty pane shows the new-pane chooser (`desktop/new_pane.rs`): Open
terminal, a filter and the tmux sessions. In a workspace with a verified
profile connection it also shows **Reports & updates** and **Skills, usage,
team…**, the profile's agents as one tree and its connections before the
other sessions, the seven Reports &
updates sections and the views list. Tab and Shift-Tab move between the lists; a chosen section opens
once and is not saved with the pane. Each view lives in `desktop/views/` and
follows its design board with its own header (`view_header`), controls, list
and footer; a view pane has no generic pane header.
A view keeps its last data when Backbone stops answering and says so in a
band at the bottom.

Views follow four rules:

- **A view is a pane.** It never opens or takes over another pane by itself;
  only an explicit choice such as ⌥-click in Team opens one beside it.
- **List, then document, in the same pane.** Choosing a skill or policy
  replaces the list with the reader (`views/reader.rs`): a `back_button` named
  after where it returns ("Skills", "Policies", "worker's brief"), the
  document's place in that list, **Copy Markdown**, a summary `info_card` and
  the rendered text. Esc goes back; `[` and `]` move through the list.
- **One agent's things live in the agent view.** Its Skills, Policies and
  Usage are sections of the Agent view. The team-wide Skills, Policies and
  Tags views never name agents in their rows; they say how a thing is
  delivered (layer, tag, `all`) and how many agents that reaches.
- **Read only, except where acting is the view's job.** Views only read;
  nothing approves, tags, edits or starts anything. Connections and Access
  are the exceptions: they send the person's own decision to Backbone and
  show what Backbone returns, a refusal and its reason included.
- **Group, then list.** A list people browse is grouped: sections for what
  kind of thing it is, subgroups for where it comes from or who receives it,
  and one line per row. Descriptions belong in the reader, not the list.
  Team groups agents by workspace folder, with an agent whose folder is named
  `coordinator` first and the others beneath it.

Agent states always pair a shape with a colour, so they read without colour.
Backbone's states use four visual categories (`AgentState::from_runtime`):
attention (`waiting_for_human`, `blocked`), active (`busy`, `starting`), idle
(`idle`, `running`) and unknown. Labels preserve the difference between
blocked and waiting, and between starting and working. The active arc rotates;
other indicators stay still.

## Recorded interactions

Interactions sits beside Current plans under Reports & updates. The agent list
shows logical sent/received counts, failed handoffs and retained activity. Its
native ledger groups one agent's messages by local hour. A shaped direction mark,
written arrow and actor name communicate direction without relying on colour;
“You” uses the interface font while agent names use mono. The original has its
own selectable frame, separate from a later conversation.

The rail scrolls with the rows and uses their geometry. A message mark sits at
its row centre; collapsed runs contain each actual message mark and a bracket.
Labels hold time still. Gaps use `6 × √minutes`, capped at 160 px, with a threshold
of 2, 5 or 10 minutes for the hour, seven-hour/custom and day windows. Busy stretches
of at least two contiguous messages with one counterparty, at most 15 minutes
apart, expand inline. Explicit conversation entries form contiguous runs around
their recorded anchor; interleaved messages remain separate chronological rows.

State is observed context. Working, idle, blocked, offline and missing coverage
have distinct shapes; missing evidence never becomes idle. Quiet rows require
complete message coverage and no active message filter. Neither a quiet stretch
nor a state after a message is evidence of a cause or outcome.

From 1100 px of pane width the reader can sit beside the ledger, provided the
remaining width fits its rail, metadata columns and a readable preview. An open
or resized discussion may leave too little room; then the reader replaces the
list with a way back. Closing or shrinking the discussion restores the split
when it fits, retaining the selection and scroll position. Time-window and counterparty controls use the
shared popover and segment components. New activity waits for an explicit click,
and the selected original stays open when filters hide its row. Peer pivots retain
the window and a stack of prior selections. Discussion reuses the native
conversation panel, including retained drafts, explicit recipient roles and
stable message anchors. Loading, error, empty and stale states are distinct.

Sizes live in the `interaction_*` tokens. Drawing primitives are in
`desktop/components/interactions.rs`; timeline geometry, row construction and
reader composition are separate modules under `desktop/views/interactions/`.
No view-specific colours or new font families are added. Native accessibility
exposes rows as named buttons with selected state, the rail as an image description,
and the window, direction and recipient controls as radio groups.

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
tile is a gradient div; the closing eye and the mouth are stroked paths on a
canvas, with round ends drawn as dots; the open eye is a quad with a glow.
`[motion]` places it (`scene_ms`, `scene_face_ms`, `scene_words_ms`,
`scene_handoff_ms`, `scene_settle_ms`), and a test checks that its last frame
is `packaging/icon/agent-interface.svg`.

Any key, a click or Skip (bottom left, with its `esc` keycap) jumps to the
handoff. Interface size stays available at the bottom right throughout first
run.

## First-run screens

Every first-run and New profile screen is one shape, built once as
`components::setup_stage(mark, title, line, body)`: `ground` fills the window,
and a `setup_column` (420) wide column is centred, its top at
`max(titlebar + s12, (window height − setup_stage) / 2)`, so the mark, title
and line never move between screens. The mark is the app face at rest at
`setup_mark` (48); the title is `scene_title` in `text`, `s16` under it; the
line is `scene_line` in `muted`, `s6` under that, two lines at most; the body
starts `s24` lower. Screens cross-fade their words and body over `step_ms`.

Fields are `setup_field`: `setup_control` (36) tall, `field` with a
`line_strong` border, `accent` while focused. The name field leads with a
neutral `profile_mark` showing the first letter as it is typed; the orchestrator's
leads with the `bot` icon in `muted`. Labels are `meta` in `muted`, `s6` above
their control, groups `s16` apart. The main button is `setup_button`: the
column's width, `setup_control` tall, `s20` above; off it stays legible in
`field` and `muted`, busy it turns an arc. Quiet actions are `text_action`:
`meta` in `muted`, `text` with a `hover` fill under the pointer, `s12` under
the button at the column's ends.

Name shows "Git commits as" the name and email on one `meta` line, the name in
`text`, with Change at its end; Change, or a computer with no Git name, opens
two fields. The orchestrator shows its Name, "Runs in" with `tool_card`s two to a row
(`s8` apart; selected takes `accent_soft` and the `focus` ring; the state line
is `meta`, with a trailing Install or Update), then Start, and More options
opens one `panel` group with folder, instructions, model, hooks, greeting and orchestrator.
Errors are `meta` in `attention_text` under the button. When something needs
the person, the same shape holds one button: "Install tmux to continue", or
"Agents can't start yet" with Try again, Continue with terminals and Details,
whose reason is `meta` in the mono font on `field`. Without Agent Backbone,
"Agent Backbone isn't installed" has Continue with terminals as its button and
Check again as a text action.

When the orchestrator's pane opens, the stage fades over `reveal_ms` and the
navigation panel eases in from 24 px to the left. New profile, from the menu,
shows the same screens across the content area.

## Interaction patterns

- Right-click opens options for a tab, the workspace block or a slot. A tab's
  layout thumbnail turns into its ⋯ on hover.
- Double-click renames the selected tab or the workspace in place; the status
  row shows the editing keys.
- Command-K opens Jump: tabs, attached panes, agents and commands across every
  workspace; Up and Down move, Enter goes, Escape closes.
- Drag the panel's right edge or the gap between panes to resize; sizes are
  saved when the drag ends.
- Settings (Command-comma or the switcher's sliders) apply at once to every
  window and are saved in `~/.config/agent-interface/settings.toml`.

## Icons

A curated subset of [Lucide](https://lucide.dev) 0.460.0 (ISC licence,
`assets/icons/LICENSE-lucide`), plus this project's `agent-arc`,
`agent-play`, `step-check` and `arrow-head` shapes. To add one, copy its SVG from the same Lucide release into
`crates/app/assets/icons/` and add its name to `icons!` in `desktop/icons.rs`
(and to `WORKSPACE` if workspaces may choose it).

## Handing over a design

A new direction is quickest to implement when it is expressed in these terms:
token values per theme (new tokens named with their role), components with
their states, and screens of the main window, menus, empty states and each
Settings page. Values that already have a token should reuse its name.
