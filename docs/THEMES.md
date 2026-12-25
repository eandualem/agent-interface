# Write a theme

Agent Interface ships Dark and Light, twelve popular themes, and reads your
own themes from JSON files. This page describes the theme file format and
the tokens a theme can set. The [user guide](GUIDE.md#find-work-and-change-appearance)
covers choosing a theme in Settings.

## Where themes live

Your themes are files in `~/.config/agent-interface/themes/`, or
`$XDG_CONFIG_HOME/agent-interface/themes/` when that variable is set and not
empty: the `themes` folder beside the settings file. Settings › Appearance ›
**Customize…** copies the chosen theme into a new file there and opens it in
the editor; when one of your own themes is selected, **Edit JSON** opens it in
the editor. In the editor, **Revert** restores the editor's last saved
text, and choosing **Back**, closing Settings or quitting with unsaved changes
asks you to confirm with **Discard changes** (or a second close or quit);
switching to another Settings page keeps the open editor as it is.

The **Import** menu offers **From VS Code** when the app finds your current
VS Code colour theme. Its tooltip names the theme. Choose **VS Code theme file…**
to import a file instead. You can also write a file yourself. Settings reads
the folder when you open it, so close and reopen Settings to see a file you
added there yourself.

## The theme file

A theme names the theme it `extends` and sets any tokens it changes, using the
group and token names below:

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

- Without `extends`, a theme extends Dark. Without `name`, it is named after
  its file's id.
- Anything left out comes from the extended theme, except a colour that
  [follows from others](#colours-made-from-others) the theme sets. When an update
  changes a bundled theme's colours, a theme over it takes the new ones wherever it
  sets none itself; a copy made with **Customize…** sets them all. `type` (`"dark"` or
  `"light"`) is inherited too, so a theme over Light is light unless it sets
  `"type": "dark"`; it tells web views and window captions which kind of
  theme it is.
- Comments, trailing commas and an optional `"$schema"` key (ignored by the
  loader) are allowed. Theme files are limited to 256 KiB. The `extends` chain
  can contain up to 8 theme files, including the selected file, followed by the
  built-in Dark or Light base (cycles are rejected). Colours are `#rrggbb` or
  `#rrggbbaa`; sizes are pixels, `motion` values milliseconds (1 or more),
  weights 100 to 900, and `pane_dim`, `off_dim`, `chrome_fade`, `wash`,
  `wash_strong`, `layout_agent` and `layout_pane` opacities. `terminal.palette`
  lists all 16 colours. `size.panel_min` may not exceed `size.panel_max`, including the
  value inherited from the extended theme, and `size.conversation_width` is
  4000 or less.
- The terminal text size and the interface size stay in Settings, so
  `font.terminal_size` is not a theme setting; `font.mono` applies on every
  system.
- The app's editor does not save a theme with a mistake, such as an unknown
  or malformed token, and the theme in use stays as it was. Tokens earlier
  versions had and this one no longer draws, such as `color.edge`, still load
  and change nothing, so a theme written for 0.4.2 keeps working. When a save fails
  and the editor can locate the mistake, it marks that line.
- The Appearance picker leaves out a file that cannot be read as a theme,
  without a message. Fix such a file in a text editor, close and reopen
  Settings, then choose the theme in Appearance.
- If the chosen theme cannot be read when the app starts, for example because
  its file was changed or removed, Dark is used instead and Appearance says
  why.

The file's id is its name without `.json`: up to 64 lowercase letters,
digits and hyphens, not starting with a hyphen. `dark`, `light` and the
bundled themes' ids are taken, so a file with one of those names is not
listed.

## Import from VS Code

Importing reads a colour theme's `colors` map: editor, side bar and menu
backgrounds become `surface`, `panel` and `menu`, list hover and selection
become `hover` and `selected`, the first visible highlight among the activity
bar badge, progress bar, button, focus border, badge and link becomes the
accent, error colours become `attention`, the diff editor's line and text
backgrounds become the washes behind changed code when code can be read on
them, and `terminal.*` keys set the terminal colours. Of the syntax colours
(`tokenColors`) it reads those of strings and numbers; where one would not
read on the pane or on a changed line, it is made lighter or darker, its hue
kept, until it reaches 4.5:1. The line numbers' colour becomes `faint`, moved
toward `muted` where it would not show, and `muted` itself where it is brighter
than that. What the theme leaves out is [made from its own
colours](#colours-made-from-others). A theme file's `include`d parents are
read first, and whether a theme is light comes from its own `type` or the
nearest included parent's, then, for **Import from VS Code**, its extension's
listing, then its editor background, and is Dark otherwise. Settings also
offers the theme chosen in VS Code directly: it reads `workbench.colorTheme`
from VS Code's user settings and finds that theme among the installed and
built-in extensions. The result is a full theme file to adjust in the editor.
Each VS Code theme, settings or manifest file read during import is limited to
1 MiB, and `include` chains to 8 parent files.

The bundled themes were made the same way, from each project's own VS Code
theme or published palette (Dracula, One Dark Pro, Tokyo Night, Catppuccin
Mocha and Latte, Nord, Gruvbox, Solarized Dark and Light, GitHub Dark and
Light, One Light), with an accent chosen where the original's buttons are
grey, and a colour of words or code made lighter or darker, or taken from
elsewhere in the palette, where it would not read or was too close to another.
Their sources and MIT licences are listed in
[`packaging/extra-notices.txt`](../packaging/extra-notices.txt).

## Tokens

The tables below cover the tokens most themes change. The app's
[`tokens.toml`](../crates/app/assets/design/tokens.toml) is the reference for
token names and their built-in values, and most entries have a comment saying
where the token is used. Its `font.mono_linux` and `font.terminal_size` are
built-in settings that a theme file cannot override.

### Colours (`color`)

| Token | Role |
| --- | --- |
| `chrome` | The window, behind the navigation panel, the panes, the status row and the setup screens. |
| `ground` | Veils over the window and recessed wells inside views |
| `panel` | Settings navigation, bars and cards inside views, and a conversation's message box |
| `surface` | Panes and Settings pages |
| `outgoing_surface`, `outgoing_border` | Outgoing message bubble fill and border in conversations |
| `field` | Inputs, keycaps, popovers, and lifted cards such as an open conversation |
| `hover` | Row and button hover |
| `raised`, `raised_hover` | Cards and row groups raised off the pane in the Documents and Sheets lists; one of them, or its row, under the pointer. |
| `selected` | Selected row |
| `line`, `line_strong` | Hairlines and rules; field and keycap borders |
| `text`, `text_2` | Body and selected text; unselected rows and pane titles |
| `muted` | Labels, meta, inactive icons |
| `faint` | Quiet shapes (idle ring, chevrons, the code view's line numbers, the ├ and └ guides under a coordinator in Team); disabled buttons and menu items, placeholder text in empty fields and choices, and gap labels in Interactions; one of the neutral shades an HTML Document's own colours are mapped onto |
| `accent`, `accent_text`, `on_accent`, `accent_soft` | Selection, working and focus; as text, and the tick or icon of the one chosen; text on an accent fill; tint fills |
| `focus`, `focus_halo` | Focused pane border and focus rings; glow around the focused pane |
| `attention`, `attention_text`, `on_attention`, `attention_soft` | Needs you, destructive actions, errors |
| `ok` | Active presence dot, connected, done |
| `info`, `violet`, `green` | Inbound events, state and waiting accents, and cache reads; cache writes; output tokens (`info` and `violet` also in the theme editor's JSON). In the code view `info` is for types and `violet` for keywords |
| `code` | Inline code in a document; functions in the code view |
| `code_string`, `code_number` | Strings, and numbers and constants, in the code view; `code_string` also in the theme editor |
| `added_wash`, `added_strong`, `removed_wash`, `removed_strong` | In the code view, behind a line put in and the words put in there; behind a line taken out and the words taken out there. Give them an alpha, since the code is drawn on top |
| `shadow` | Popover shadow |
| `menu`, `menu_line` | A menu's ground and its edge. |
| `mark_from`, `mark_to`, `mark_edge`, `mark_glyph`, `mark_eye`, `mark_glow` | The app mark in the opening scene: its tile's gradient and hairline, the closed eye and mouth, the open eyes and the cursor eye's glow. The same in both themes, like the icon |
| `pane_dim` | Opacity of unfocused panes' content |
| `off_dim` | Opacity of what is off or busy, and of what is being dragged |
| `chrome_fade` | How far the window fades from `chrome` toward `accent` at its foot |
| `wash`, `wash_strong` | Opacity of the text colour laid over the window for hover in the navigation panel and the closed Chat toggle; for its selection, keycaps, the status row's hover, a menu's row under the pointer or chosen, a bordered button under the pointer, and the Chat toggle open or hovered |
| `well` | The shaded block the pinned tabs sit in |
| `layout_agent`, `layout_pane` | Opacity of the text colour for an agent's pane, and for any other pane, in a tab's picture of its layout |

### Colours made from others

A theme that sets a colour and leaves out those that follow from it gets them
made from its own colours instead of the extended theme's. So `surface`,
`text`, `accent`, `attention` and `ok` already give a whole theme. A colour a
parent theme chose is kept; one that is only what this table makes of the
parent's own colours is made again. So are `on_accent` and `on_attention` where
they no longer read on the fill the theme sets. A theme counts as light here
when its `surface` is lighter than its `text`, whatever its `type`.

A colour set by a theme of the other kind, dark for a light theme or light for
a dark one, wherever that stands in the chain, is also made again where it does
not do here:

- the lines and edges `line`, `line_strong`, `menu_line` and
  `outgoing_border`, always;
- `well`, unless `text_2` would be harder to read on the one made;
- a ground that `text` does not read on, and a wash on changed lines that
  `text` or `muted` does not;
- a word that does not read on something it is drawn on, unless the one made
  would be harder to read somewhere, on the window too;
- `accent` and `attention` where they do not show on the pane, or on a window
  close to it: they keep their hue and become darker or lighter;
- `accent_soft`, `focus`, `focus_halo` and `attention_soft`, which follow
  those, or the ones your theme sets;
- `ok`, `green`, `info`, `violet` and `code` where they do not read: they
  become Light's or Dark's own. So do Dark's and Light's own `accent` and
  `attention`;
- in a terminal of the other kind than the one they were set for,
  `terminal.palette`, and `terminal.cursor` where it does not show.

To keep one of these as it is, set it in your theme. The next theme of the kind
that set the colour gets it back. No colour reads on a light pane and a dark
window at once, so a theme that has both sets `text_2`, `muted`, `accent_text`,
`attention_text`, `accent`, `attention` and `ok` itself.

| Left out | Made from | How, in a dark theme (in a light one) |
| --- | --- | --- |
| `ground` | `surface`, `text` | `surface` mixed 5% away from `text` (12% toward it) |
| `chrome` | `ground`, `surface`, `text` | `surface` mixed 9% toward `text` (`ground`, when its contrast to `surface` is at least 1.1) |
| `panel` | `surface`, `text` | 2% away from `text` (2% toward it) |
| `outgoing_surface`, `outgoing_border` | `surface`, `text` | 3% and 10% toward `text` (5% and 14%) |
| `field`, `raised` | `surface`, `text` | 2% and 5% toward `text` (each 80% toward white) |
| `raised_hover`, `menu_line` | `surface`, `text` | 8% and 22% toward `text` (3% and 17%) |
| `hover`, `selected` | `surface`, `text` | 2.5% and 5.5% toward `text` (6.5% and 10%) |
| `line`, `line_strong` | `surface`, `text` | 5% and 11% toward `text` (11% and 18%) |
| `text_2`, `muted`, `faint` | `surface`, `text` | 84%, 66% and 44% of the way to `text` (84%, 70% and 50%); `text_2` and `muted` go on until they read or are `text` itself, `text_2` on `chrome` and at the window's foot too; `faint` goes on until it has 3:1 on `surface`, 2.4:1 at the window's foot and 2.9:1 on the changed lines' washes, or is `muted` itself, which it never goes past. Where a theme changes only what these are drawn on, as `chrome`, its parent's are kept and go on in the same way if they no longer show there |
| `accent_text`, `attention_text` | `accent`, `attention` | The same colour, made to read |
| `on_accent`, `on_attention` | `accent`, `attention`, `surface`, `text` | `surface` or `text`, whichever reads better on the fill; black or white where neither reaches 4.5:1 |
| `menu` | `surface`, `text`, and in a dark theme the words on a menu | 14% toward `text`, or less, but at least 5%, until `text`, `text_2`, `muted`, `accent_text` and `attention_text` have 4.5:1 on it, and on a row washed with `wash_strong` the first two 4.5:1 and the others 3:1 (80% toward white) |
| `accent_soft`, `focus`, `focus_halo`, `attention_soft` | `accent`, `attention` | The same colour at the built-in theme's opacity |
| `added_wash`, `removed_wash` | `ok`, `attention` | The same colour at the built-in theme's opacity |
| `added_strong`, `removed_strong` | `ok`, `attention`, and the code drawn on them | The same colour at the built-in theme's opacity, or weaker until `text_2` has 4.5:1 on it and the other colours of code 3:1, but never so weak that the words no longer stand out from their line |
| `code_string` | `green` | The same colour, made to read |
| `code_number` | `code`, `attention` | Halfway between them, made to read |
| `well` | `ground` (`text`) | The same colour at the built-in theme's opacity |
| `terminal.background`, `terminal.text`, `terminal.cursor` | `surface`, `text`, `accent` | The same colour. Where a theme chose only one of ground and text, the other is made only if the two then read at 4.5:1. If the two are then under 3:1 (4.5:1 where it chose neither), the other becomes the first that reads of `surface` or `text`, Dark's, Light's, black and white. A see-through text counts here as if it were opaque where a theme chose it |
| `terminal.palette` | `terminal.background`, `terminal.text` | Dark's 16 colours when the ground is darker than the text, otherwise Light's |

"Made to read" keeps the hue and makes the colour only as much lighter (darker
in a light theme) as gives a contrast of 4.5:1 on `surface`, for the code
colours on the changed lines' washes too, for `accent_text` on `accent_soft`
over `surface`, `raised` and `panel`, and for `attention_text` on `raised`,
`field`, and `attention_soft` over `surface` and `panel`. A `panel` or a
`field` far from `surface`, with a contrast of more than 1.3:1 to it, does not
count there.

In a dark theme Settings and quick views have a page of their own, made from
`chrome`. Where one of a theme's word colours would not read on it, that page
alone draws it a little further from the page; the panes keep the colour as the
theme has it. `text` moves with `text_2`, so that the two stay apart.

### Terminal colours (`terminal`)

The default `text`, `background` and `cursor` colours, the selection's
background and text (`selection`, `selection_text`) and the 16 ANSI colours in
`palette`.
The built-in light terminal and native readers share a warm off-white
background. Dark's 16 ANSI colours are Ghostty's defaults, with the app's own
background, cursor and selection colours, and Light is Tomorrow, darkened so
the default text and the red, green, yellow, blue, magenta and cyan colours
(normal and bright) reach at least 4.5:1 against that background.

Text that a program draws in a colour with less than 4.5:1 on its ground, or
3:1 where the program asks for dim text, is shown a little lighter or darker,
just as far as it needs to be read. That holds in every theme; colours that
read already are shown exactly as the theme or the program has them.

### Fonts and type (`font`, `text`)

`font`: `ui` (the interface font) and `mono` (keys, numbers and terminals,
on every system). Each `text` style is a `size` and a `weight`:

| Style | Use |
| --- | --- |
| `page_title` | Settings page titles |
| `workspace` | Workspace name in the panel |
| `row`, `row_selected` | Rows and menus; the selected row |
| `status` | Status row, pane headers; the counts on agent and swarm rows |
| `meta` | Secondary details on rows |
| `label` | Uppercase section labels (AGENTS, CONNECTIONS) |
| `key` | Keycaps and numbers, in `mono` |
| `empty_title`, `body` | Empty and error states; explanatory text |
| `figure` | The headline number in a view |
| `group_title` | A major section of a grouped list; the direction an opened agent shows in Plans |
| `doc_title`, `doc_heading`, `doc_body` | A document's title, section heading and text in a reading view |
| `quote` | The question a person asked, atop an answer |
| `view_title` | A view's title in its header, as a quick view's |
| `code` | The text of the code view, in the mono font |
| `card_title`, `step_mark` | A card's title, such as an account's in Usage; the `!` in a waiting mark |
| `scene_title`, `scene_line` | The app's name and tagline in the opening scene. Setup screens reuse the tagline style for their subtitles. |
| `setup_title` | Titles on first-run and New profile screens |

### Spacing, radii and sizes (`space`, `radius`, `size`)

- `space`: named by value in pixels: `s2`, `s4`, `s6`, `s8`, `s10`, `s12`,
  `s14`, `s16`, `s18`, `s20`, `s24` and `s28`.
- `radius`: by use — `key`, `icon_button`, `menu_item`, `row`, `slot`,
  `pane`, `popover`, `pill`, for conversations `bubble`, `card` and
  `composer`, `over` for the card over a stopped agent's last output, `well`
  for the pinned tabs' block and `tab_cell` for a cell of a tab's picture.
- `size`: every component dimension, from `titlebar` and `panel_width` to
  `row`, `pane_header`, `status_row`, `slot`, `keycap`, `hairline` and the
  Settings panel; `menu_row`, `menu_padding` and `menu_icon` are a menu's
  item height, the room inside its edge and an item's icon.

### Timing (`motion`)

Milliseconds, each 1 or more: `spinner_ms` is one turn of the working-agent
arc; the `scene_*`, `step_ms` and `reveal_ms` values time the first-run
opening scene and screens, and `step_ms` also the screens of profile setup.
