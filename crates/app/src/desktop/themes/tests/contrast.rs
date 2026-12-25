//! What Dark, Light and every bundled theme must give the words, shapes and
//! grounds the app draws: one table of contrasts for all of them.
//!
//! A pair under its floor fails the test unless it stands here by name with
//! what it has today, and a name whose pair has changed fails it too. So no
//! theme gets worse unseen, and a mended pair leaves the list.

use std::collections::BTreeMap;

use gpui::Rgba;

use crate::desktop::{
    components::{card_edge, mix, over},
    design::{self, Colors, Design},
    reads::{contrast, distance},
    settings_pro::ok_pill,
    themes::{BUNDLED, resolve},
    views::reading::well,
};
use crate::view::alert_words;

// Each row: the colours, what they are drawn on (see `seen`), the contrast
// they need there, and the pages where they are: a `pane`, a `lifted` view as
// Settings, a `quick` one as Usage. DESIGN.md, "Tokens and themes", has the
// reasons for the floors under 4.5.

const WORDS: &str = "
    text, text_2 | surface, hover, selected, panel, field | 4.5 | pane, lifted, quick
    text, text_2 | chrome, foot, raised, raised_hover, menu, menu row | 4.5 | pane
    text, text_2 | tab well, status row | 4.5 | pane
    text, text_2 | window hover, tab well hover | 4.5 | pane
    text | window chosen, tab well chosen, status row hover | 4.5 | pane
    text | row chosen, segment chosen, quiet button | 4.5 | pane, quick
    text | quiet button on panel | 4.5 | quick
    text | accent tint | 4.5 | lifted
    text | button hover | 4.5 | pane, lifted, quick
    muted | surface | 4.5 | pane, lifted, quick
    muted | hover, selected, panel, field | 3.5 | pane, lifted, quick
    muted | chrome, foot, raised, raised_hover | 3.5 | pane
    muted | chrome | 3.5 | lifted
    muted | quiet button | 3.5 | pane, quick
    accent_text, attention_text, ok, info | surface | 4.5 | pane, lifted, quick
    accent_text, attention_text, ok | raised | 4.5 | pane
    text, text_2, attention_text | outgoing_surface | 4.5 | pane
    muted | outgoing_surface | 3.5 | pane
    attention_text | panel, field | 4.5 | pane, lifted, quick
    attention_text | hover | 3.5 | pane, quick
    ok | panel, field | 4.5 | pane, quick
    ok | hover, selected | 3.5 | pane, quick
    info | panel | 4.5 | pane
    info | hover, selected | 3.5 | pane
    accent_text, attention_text | chrome, foot, raised_hover | 3.5 | pane
    muted, attention_text | status row | 3.5 | pane
    text_2, attention_text | tint in status row | 3.5 | pane
    muted, attention_text | status row hover | 3.0 | pane
    muted, accent_text, attention_text | menu | 4.5 | pane
    muted, accent_text, attention_text | menu row | 3.0 | pane
    accent_text | accent tint, tint on panel | 4.5 | pane, lifted, quick
    accent_text | tint on raised, tint on outgoing_surface | 4.5 | pane
    accent_text | tint on raised_hover, tint in status row | 3.5 | pane
    accent_text | tint on hover | 3.5 | pane, quick
    accent_text | panel | 4.5 | quick
    accent_text | field | 4.5 | lifted
    accent_text | selected | 3.5 | pane
    accent_text | tint on chrome, tint on foot, tint on menu | 3.5 | pane
    ok pill words | ok pill | 4.5 | lifted
    attention_text | attention tint, attention tint on panel | 4.5 | pane, quick
    attention_text | attention tint | 3.0 | lifted
    attention_text | attention tint on hover | 3.5 | pane, quick
    on_accent | accent | 4.5 | pane
    on_attention | attention | 4.5 | pane
    code_string, code_number, violet, code | surface | 4.5 | pane
    code_string, code_number, violet, info | added line, removed line | 4.5 | pane
    code, muted, text_2 | added line, removed line | 4.5 | pane
    text_2 | added word, removed word | 4.5 | pane
    code_string, code_number, violet, info | added word, removed word | 3.0 | pane
    code, muted | added word, removed word | 3.0 | pane
    code | inline code | 4.5 | pane, lifted, quick
    code | panel | 4.5 | lifted
    text_2, muted, violet, info, code | code block | 4.5 | pane, quick
    code_string, code_number | code block | 4.5 | pane, quick
    code_string | field | 4.5 | lifted
    faint | panel, field | 2.4 | pane, lifted, quick
    faint | menu | 2.4 | pane
    terminal text | terminal ground | 4.5 | pane
    alert words | alert | 4.5 | pane
    selected text | selection | 4.5 | pane
";

const SHAPES: &str = "
    accent, attention | surface | 3.0 | pane, lifted, quick
    accent | panel | 3.0 | quick
    green | surface | 3.0 | pane, quick
    violet | surface | 3.0 | quick
    info | panel | 3.0 | quick
    accent, attention, ok | chrome, foot, menu | 3.0 | pane
    accent, ok | status row | 3.0 | pane
    ok | added line | 3.0 | pane
    attention_text | removed line | 3.0 | pane
    faint | surface | 3.0 | pane
    faint | surface | 2.4 | lifted, quick
    faint | foot, raised | 2.4 | pane
    faint | added line, removed line | 2.9 | pane
    cursor | terminal ground | 3.0 | pane
";

/// A pane without the focus: its words and what they lie on are painted at
/// `pane_dim`, each over the other. These floors are what its 0.85 gives in the
/// weakest theme.
const DIMMED: &str = "
    dim text_2 | surface | 4.53 | pane
    dim text | dim selected | 3.97 | pane
    dim accent_text | surface | 4.25 | pane
    dim accent_text | dim selected | 3.49 | pane
    dim attention_text | surface | 4.06 | pane
    dim attention_text | dim field | 3.65 | pane
    dim muted | surface | 3.75 | pane
    dim muted | dim field | 3.53 | pane
    dim muted | dim selected | 3.12 | pane
    dim on_attention | dim attention | 3.07 | pane
";

/// A thing under the pointer against the same at rest, a chosen one against
/// one under the pointer, a sunk block against the window around it.
const STATES: &str = "
    hover, selected | surface | 1.05 | pane, lifted, quick
    selected | hover | 1.03 | pane, lifted, quick
    raised_hover | raised | 1.05 | pane
    menu row | menu | 1.1 | pane
    button hover | field | 1.1 | pane, lifted, quick
    window hover | chrome | 1.05 | pane
    window chosen | window hover | 1.03 | pane
    tab well | chrome | 1.05 | pane
    status row | foot | 1.05 | pane
    segment hover | panel | 1.05 | pane, quick
    segment chosen | segment hover | 1.03 | pane, quick
";

/// The edge of a button that is off, which has no fill, on a page, on a card
/// and on a menu; and that of a pinned document's or sheet's card, on the page and
/// on its own fill.
const EDGES: &str = "
    line_strong | surface | 1.2 | pane, lifted, quick
    line_strong | panel | 1.1 | pane, lifted, quick
    menu_line | menu | 1.2 | pane
    card edge | surface, raised | 1.1 | pane
";

/// Colours told from each other with no word beside them: what a word of code
/// is, what state a dot, a bar or a plan's step is in, and which words of a
/// changed line were put in or taken out.
const APART: [&str; 4] = [
    "text_2, muted, violet, info, code, code_string, code_number",
    "accent, attention, ok, info",
    "added line, added word",
    "removed line, removed word",
];
/// As `distance` counts. The nearest two in Dark and in Light have 7.
const APART_LEAST: f32 = 5.0;

/// Under their floor on purpose: Dark and Light are the measure for the other
/// themes and do not move. Dark's dangerous menu items and its comments put in;
/// both themes' errors on their tint in a quick view, and Light's `ok` on a card
/// there; in Light's status row, the word whose view is open and Decisions'
/// count while its word is lit. Nord's red stays the one of its palette: a disc,
/// a bar or a dot in it shows by its hue, and words stand beside it. One Light's
/// message over the terminal is white on its red: dark words would have more
/// contrast there and read worse.
const KEPT: &str = "
    dark attention_text: menu 4.39, quick attention tint 4.22
    dark muted: added word 2.97
    light accent_text: tint in status row 3.37
    light attention_text: tint in status row 3.11, status row hover 2.99
    light attention_text: quick attention tint on panel 4.37
    light ok: quick panel 4.34
    nord attention: lifted surface 2.15, quick surface 2.26, chrome 2.31, foot 2.04, menu 2.47
    one-light alert words: alert 3.67
";

/// A token's colour, or a ground made of several, as it is seen.
fn seen(c: &Colors, design: &Design, name: &str) -> Rgba {
    let terminal = &design.terminal;
    let foot = mix(c.chrome, c.accent, c.chrome_fade);
    // The pinned tabs' block at the window's top, the status row at its foot.
    let (tabs, status) = (over(c.well, c.chrome), over(c.well, foot));
    let wash = |a: f32, under: Rgba| over(Rgba { a, ..c.text }, under);
    if let Some(name) = name.strip_prefix("dim ") {
        let whole = seen(c, design, name);
        return Rgba {
            a: whole.a * c.pane_dim,
            ..whole
        };
    }
    match name {
        "surface" => c.surface,
        "hover" => c.hover,
        "selected" => c.selected,
        "panel" => c.panel,
        "field" => c.field,
        "raised" => c.raised,
        "raised_hover" => c.raised_hover,
        "outgoing_surface" => c.outgoing_surface,
        "chrome" => c.chrome,
        "menu" => c.menu,
        "menu_line" => c.menu_line,
        "line_strong" => c.line_strong,
        "card edge" => over(card_edge(c, design.light), c.raised),
        "text" => c.text,
        "text_2" => c.text_2,
        "muted" => c.muted,
        "faint" => c.faint,
        "accent" => c.accent,
        "accent_text" => c.accent_text,
        "on_accent" => c.on_accent,
        "attention" => c.attention,
        "attention_text" => c.attention_text,
        "on_attention" => c.on_attention,
        "ok" => c.ok,
        "info" => c.info,
        "violet" => c.violet,
        "green" => c.green,
        "code" => c.code,
        "code_string" => c.code_string,
        "code_number" => c.code_number,
        "terminal text" => terminal.text,
        "terminal ground" => terminal.background,
        "cursor" => terminal.cursor,
        "alert" => terminal.palette[1],
        "alert words" => alert_words(terminal.palette[1], terminal.background, terminal.text),
        "selected text" => terminal.selection_text,
        "selection" => terminal.selection,
        "foot" => foot,
        "window hover" => wash(c.wash, c.chrome),
        "window chosen" => wash(c.wash_strong, c.chrome),
        "tab well" => tabs,
        "tab well hover" => wash(c.wash, tabs),
        "tab well chosen" => wash(c.wash_strong, tabs),
        "status row" => status,
        "status row hover" => wash(c.wash_strong, status),
        "row chosen" => wash(c.wash_strong, c.surface),
        // As `components::button` fills a quiet one.
        "quiet button" => wash(0.08, c.surface),
        "quiet button on panel" => wash(0.08, c.panel),
        "segment hover" => wash(c.wash, c.panel),
        "segment chosen" => wash(c.wash_strong, c.panel),
        "menu row" => wash(c.wash_strong, c.menu),
        "button hover" => wash(c.wash_strong, c.field),
        "accent tint" => over(c.accent_soft, c.surface),
        "tint on raised" => over(c.accent_soft, c.raised),
        "tint on panel" => over(c.accent_soft, c.panel),
        "tint on raised_hover" => over(c.accent_soft, c.raised_hover),
        "tint on outgoing_surface" => over(c.accent_soft, c.outgoing_surface),
        "tint on hover" => over(c.accent_soft, c.hover),
        "tint on chrome" => over(c.accent_soft, c.chrome),
        "tint on foot" => over(c.accent_soft, foot),
        "tint on menu" => over(c.accent_soft, c.menu),
        "tint in status row" => over(c.accent_soft, status),
        "attention tint" => over(c.attention_soft, c.surface),
        "attention tint on panel" => over(c.attention_soft, c.panel),
        "attention tint on hover" => over(c.attention_soft, c.hover),
        "ok pill" => over(ok_pill(c).0, c.panel),
        "ok pill words" => ok_pill(c).1,
        "inline code" => mix(c.surface, c.text, 0.05),
        "code block" => well(c.surface, c.ground),
        "added line" => over(c.added_wash, c.surface),
        "added word" => over(c.added_strong, over(c.added_wash, c.surface)),
        "removed line" => over(c.removed_wash, c.surface),
        "removed word" => over(c.removed_strong, over(c.removed_wash, c.surface)),
        _ => panic!("no colour is named {name}"),
    }
}

/// Every pair of `theme` under its floor, as the lists name it, and its value.
fn misses(theme: &str) -> Vec<(String, f32)> {
    let design = resolve(theme).unwrap();
    let pages = [
        ("pane", design.colors.clone()),
        ("lifted", design::lift(&design)),
        ("quick", design::quick_colors(&design)),
    ];
    let mut misses = Vec::new();
    let tables = [WORDS, SHAPES, DIMMED, STATES, EDGES];
    for row in tables.iter().flat_map(|table| table.trim().lines()) {
        let mut cells = row.split('|').map(str::trim);
        let mut cell = || cells.next().expect(row);
        let (colours, grounds, least, on) = (cell(), cell(), cell(), cell());
        let least: f32 = least.parse().expect(row);
        for colour in colours.split(", ") {
            for ground in grounds.split(", ") {
                let mut drawn = Vec::new();
                for (page, c) in pages.iter().filter(|(page, _)| on.contains(page)) {
                    // The dimmed ones are see-through, all others are not.
                    let under = over(seen(c, &design, ground), c.surface);
                    let pair = (over(seen(c, &design, colour), under), under);
                    // A light theme's views keep most of the pane's colours.
                    if drawn.contains(&pair) {
                        continue;
                    }
                    let now = contrast(pair.0, pair.1);
                    if now < least {
                        let ground = match *page {
                            "pane" => ground.to_owned(),
                            page => format!("{page} {ground}"),
                        };
                        misses.push((format!("{theme} {colour}: {ground}"), now));
                    }
                    drawn.push(pair);
                }
            }
        }
    }
    let c = &design.colors;
    for colours in APART {
        let colours: Vec<&str> = colours.split(", ").collect();
        for (at, one) in colours.iter().enumerate() {
            for other in &colours[at + 1..] {
                let now = distance(seen(c, &design, one), seen(c, &design, other));
                if now < APART_LEAST {
                    misses.push((format!("{theme} {one}: apart from {other}"), now));
                }
            }
        }
    }
    misses
}

#[test]
fn every_shipped_theme_shows_its_words_and_shapes_where_they_are_drawn() {
    let mut named = BTreeMap::new();
    for line in KEPT.trim().lines() {
        let (colour, grounds) = line.trim().split_once(": ").expect(line);
        for ground in grounds.split(", ") {
            let (ground, value) = ground.rsplit_once(' ').expect(line);
            let value: f32 = value.parse().expect(line);
            let twice = named.insert(format!("{colour}: {ground}"), value);
            assert!(twice.is_none(), "{colour}: {ground} is named twice");
        }
    }
    let mut wrong = Vec::new();
    let themes = ["dark", "light"].into_iter();
    for theme in themes.chain(BUNDLED.iter().map(|(id, _)| *id)) {
        for (pair, now) in misses(theme) {
            match named.remove(&pair) {
                Some(value) if (now - value).abs() < 0.01 => {}
                Some(value) => wrong.push(format!("{pair} {now:.2}, named with {value}")),
                None => wrong.push(format!("{pair} {now:.2}, which is too little")),
            }
        }
    }
    for pair in named.keys() {
        wrong.push(format!("{pair} is no longer too little: take it out"));
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
