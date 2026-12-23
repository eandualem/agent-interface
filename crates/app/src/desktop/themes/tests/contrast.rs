//! What Dark, Light and every bundled theme must give the words, shapes and
//! grounds the app draws: one table of contrasts for all of them.
//!
//! A pair under its floor fails the test unless it stands here by name with
//! what it has today, and a name whose pair has changed fails it too. So no
//! theme gets worse unseen, and a mended pair leaves the list.

use std::collections::BTreeMap;

use gpui::Rgba;

use crate::desktop::{
    components::{mix, over},
    design::{self, Colors},
    themes::{BUNDLED, made::contrast, resolve},
};

// Each row: the colours, what they are drawn on (see `seen`), the contrast
// they need there, and the pages where they are: a `pane`, a `lifted` view as
// Settings, a `quick` one as Usage. DESIGN.md, "Tokens and themes", has the
// reasons for the floors under 4.5.

const WORDS: &str = "
    text, text_2 | surface, hover, selected, panel, field | 4.5 | pane, lifted, quick
    text, text_2 | chrome, foot, raised, raised_hover, menu, menu row | 4.5 | pane
    text, text_2 | tab well, status row | 4.5 | pane
    text, text_2 | window hover, tab well hover | 4.5 | pane
    text | window chosen, tab well chosen, segment chosen, status row hover | 4.5 | pane
    text | button hover | 4.5 | pane, lifted, quick
    muted | surface | 4.5 | pane, lifted, quick
    muted | hover, selected, panel, field | 3.5 | pane, lifted, quick
    muted | chrome, foot, raised, raised_hover | 3.5 | pane
    accent_text, attention_text, ok, info | surface | 4.5 | pane, lifted, quick
    accent_text, attention_text, ok | raised | 4.5 | pane
    attention_text | panel, field | 4.5 | pane, lifted, quick
    attention_text | hover | 3.5 | pane, quick
    accent_text, attention_text | chrome, foot, raised_hover | 3.5 | pane
    muted, attention_text | status row, tint in status row | 3.5 | pane
    muted, attention_text | status row hover | 3.0 | pane
    muted, accent_text, attention_text | menu | 4.5 | pane
    muted, accent_text, attention_text | menu row | 3.0 | pane
    accent_text | accent tint, tint on panel | 4.5 | pane, lifted, quick
    accent_text | tint on raised, tint on outgoing_surface | 4.5 | pane
    accent_text | tint on raised_hover, tint in status row | 3.5 | pane
    accent_text | tint on hover | 3.5 | pane, quick
    attention_text | attention tint | 4.5 | pane, quick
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
";

const SHAPES: &str = "
    accent, attention | surface | 3.0 | pane, lifted, quick
    green | surface | 3.0 | pane, quick
    violet | surface | 3.0 | quick
    accent, attention, ok | chrome, foot, menu | 3.0 | pane
    accent, ok | status row | 3.0 | pane
    ok | added line | 3.0 | pane
    attention_text | removed line | 3.0 | pane
    faint | surface | 3.0 | pane
    faint | surface | 2.4 | lifted, quick
    faint | foot, raised | 2.4 | pane
    faint | added line, removed line | 2.9 | pane
";

/// A thing under the pointer against the same at rest, a chosen one against
/// one under the pointer.
const STATES: &str = "
    hover, selected | surface | 1.05 | pane, lifted, quick
    selected | hover | 1.03 | pane, lifted, quick
    raised_hover | raised | 1.05 | pane
    menu row | menu | 1.1 | pane
    button hover | field | 1.1 | pane, lifted, quick
    window hover | chrome | 1.05 | pane
    window chosen | window hover | 1.03 | pane
    segment hover | panel | 1.05 | pane, quick
    segment chosen | segment hover | 1.03 | pane, quick
";

/// Colours told from each other with no word beside them: what a word of code
/// is, and what state a dot, a bar or a plan's step is in.
const APART: [&str; 2] = [
    "text_2, muted, violet, info, code, code_string, code_number",
    "accent, attention, ok, info",
];
/// As `distance` counts. The nearest two in Dark and in Light have 7.
const APART_LEAST: f32 = 5.0;

/// Under their floor on purpose: Dark and Light are the measure for the other
/// themes and do not move. Dark's dangerous menu items, its errors on their tint
/// in a quick view and its comments put in; in Light's status row, the word whose
/// view is open and the counts beside words that are lit. Nord's red stays the
/// one of its palette: a disc, a bar or a dot in it shows by its hue, and words
/// stand beside it.
const KEPT: &str = "
    dark attention_text: menu 4.39, quick attention tint 4.22
    dark muted: added word 2.97
    light accent_text: tint in status row 3.37
    light attention_text: tint in status row 3.11, status row hover 2.99
    light muted: tint in status row 3.46
    nord attention: lifted surface 2.15, quick surface 2.26, chrome 2.31, foot 2.04, menu 2.11
";

/// Faults the bundled themes still have. A fix takes its pairs out.
const NOT_YET: &str = "
    catppuccin-latte accent_text: tint on outgoing_surface 4.08
    catppuccin-latte attention_text: panel 4.46, quick panel 4.50, status row 3.41
    catppuccin-latte attention_text: tint in status row 2.95, attention tint 4.06
    catppuccin-latte attention_text: attention tint on hover 3.37
    catppuccin-latte code: added line 4.31, removed line 4.26
    catppuccin-latte info: surface 4.34, added line 3.78, removed line 3.74, added word 2.84
    catppuccin-latte info: removed word 2.68
    catppuccin-latte muted: selected 3.49, status row 3.38, tint in status row 2.92, added line 4.15
    catppuccin-latte muted: removed line 4.10, removed word 2.94
    catppuccin-latte text: status row hover 4.46
    catppuccin-latte text_2: selected 4.45, status row 4.32, tab well hover 4.41, added word 3.97
    catppuccin-latte text_2: removed word 3.75
    catppuccin-mocha accent_text: lifted accent tint 4.38
    catppuccin-mocha attention_text: quick attention tint 4.47
    catppuccin-mocha info: added word 2.95
    catppuccin-mocha muted: added word 2.79
    catppuccin-mocha text_2: added word 3.51, removed word 4.46
    dracula attention: menu 2.94
    dracula attention_text: lifted surface 3.64, quick surface 3.85, raised 4.48, lifted panel 4.45
    dracula attention_text: quick panel 4.36, lifted field 4.45, quick field 4.36, quick hover 3.38
    dracula attention_text: tint in status row 3.45, menu 3.35, menu row 2.61, attention tint 4.47
    dracula attention_text: quick attention tint 3.42, quick attention tint on hover 3.05
    dracula code_number: added word 2.38
    dracula muted: menu 4.20, added word 2.47
    dracula text_2: added word 3.85
    dracula violet: added line 4.33, added word 2.28
    github-dark accent: menu 2.87
    github-dark accent_text: menu 4.10, lifted accent tint 4.01, quick accent tint 4.21
    github-dark accent_text: lifted tint on panel 4.40, quick tint on panel 4.44
    github-dark attention_text: lifted surface 4.47, menu 3.97, quick attention tint 4.10
    github-dark hover: surface 1.01
    github-dark info: lifted surface 3.99, quick surface 4.21, added line 4.40, added word 2.51
    github-dark info: removed word 2.56
    github-dark muted: selected 3.46, lifted selected 3.47, menu 3.57, menu row 2.76
    github-dark muted: added line 4.42, added word 2.52, removed word 2.57
    github-light accent: apart from ok 2.78
    github-light accent_text: tint on outgoing_surface 4.35, tint in status row 3.43
    github-light attention_text: tint in status row 3.27
    github-light code: added line 4.45, removed line 4.40, inline code 4.42
    github-light muted: tint in status row 3.20
    gruvbox-dark accent_text: lifted accent tint 3.76, quick accent tint 3.93
    gruvbox-dark accent_text: lifted tint on panel 4.46, quick tint on panel 4.36
    gruvbox-dark attention_text: lifted surface 3.81, quick surface 4.00, tint in status row 3.15
    gruvbox-dark attention_text: menu 3.68, menu row 2.96, quick attention tint 3.55
    gruvbox-dark attention_text: quick attention tint on hover 3.21
    gruvbox-dark code_number: added word 2.73
    gruvbox-dark info: lifted surface 3.92, quick surface 4.12, added line 4.24, added word 2.53
    gruvbox-dark muted: lifted surface 4.11, quick surface 4.32, lifted selected 3.21
    gruvbox-dark muted: quick selected 3.36, tint in status row 3.14, menu 3.67, menu row 2.95
    gruvbox-dark muted: added line 4.11, added word 2.45
    gruvbox-dark text_2: added word 3.97
    gruvbox-dark violet: surface 3.48, added line 2.70, removed line 3.02, added word 1.61
    gruvbox-dark violet: removed word 2.09, quick surface 2.62
    nord accent_text: lifted accent tint 3.77, quick accent tint 3.92, quick tint on panel 4.44
    nord accent_text: tint on outgoing_surface 4.22
    nord attention_text: lifted surface 3.74, quick surface 3.92, field 4.27
    nord attention_text: tint in status row 3.29, menu 3.66, menu row 2.98
    nord attention_text: quick attention tint 3.59, quick attention tint on hover 3.27
    nord code_number: added word 2.82
    nord code_string: added word 2.95
    nord info: lifted surface 3.27, quick surface 3.43, added line 3.59, removed line 4.11
    nord info: added word 2.24
    nord muted: lifted surface 4.05, quick surface 4.25, lifted selected 3.22, quick selected 3.36
    nord muted: tint in status row 3.36, menu 3.74, added line 4.20, added word 2.61
    nord ok: lifted surface 4.32
    nord text_2: lifted selected 4.04, quick selected 4.21, menu row 4.05, added word 3.47
    nord violet: surface 4.41, added line 3.42, removed line 3.91, added word 2.12
    nord violet: removed word 2.98
    one-dark accent: apart from info 0.00
    one-dark accent_text: lifted accent tint 4.19, quick accent tint 4.34
    one-dark attention_text: lifted surface 3.76, quick surface 3.91, raised 4.10, lifted panel 4.44
    one-dark attention_text: quick panel 4.33, lifted field 4.44, quick field 4.33
    one-dark attention_text: tint in status row 3.12, menu 3.43, menu row 2.92, attention tint 3.86
    one-dark attention_text: quick attention tint 3.37, quick attention tint on hover 3.12
    one-dark code: added word 2.73, lifted inline code 4.47
    one-dark code_number: added word 2.70
    one-dark info: added word 2.74
    one-dark muted: lifted surface 3.96, quick surface 4.11, lifted selected 3.28
    one-dark muted: quick selected 3.40, tint in status row 3.16, menu 3.47, menu row 2.95
    one-dark muted: added line 3.53, removed line 3.91, added word 2.12, removed word 2.70
    one-dark text: menu row 4.23
    one-dark text_2: lifted hover 4.48, lifted selected 4.03, quick selected 4.18, menu 4.43
    one-dark text_2: menu row 3.77, added word 2.71, removed word 3.45
    one-dark violet: surface 4.05, added line 3.11, removed line 3.45, added word 1.87
    one-dark violet: removed word 2.38
    one-light accent: status row 2.84, apart from info 3.58
    one-light accent_text: tint on outgoing_surface 4.29, tint in status row 3.49
    one-light attention_text: panel 4.18, quick panel 4.37, status row 3.16, tint in status row 2.82
    one-light attention_text: status row hover 2.76, attention tint 4.21
    one-light attention_text: attention tint on hover 3.50
    one-light code: lifted panel 4.38
    one-light info: surface 3.88, added line 3.48, removed line 3.49, added word 2.79
    one-light info: removed word 2.75
    one-light muted: status row 3.29, tint in status row 2.93, status row hover 2.87
    one-light ok: surface 3.07, raised 3.18, chrome 2.43, foot 2.25, status row 2.02
    one-light ok: added line 2.76
    solarized-dark accent_text: lifted accent tint 4.11, quick accent tint 4.23
    solarized-dark accent_text: tint on outgoing_surface 4.16
    solarized-dark attention_text: surface 4.47, lifted surface 3.73, quick surface 3.85
    solarized-dark attention_text: raised 4.13, lifted panel 4.32, quick panel 4.22, field 3.87
    solarized-dark attention_text: lifted field 4.32, quick field 4.22, tint in status row 3.31
    solarized-dark attention_text: menu 3.54, attention tint 4.13, quick attention tint 3.57
    solarized-dark attention_text: quick attention tint on hover 3.34
    solarized-dark code: added line 3.95, removed line 4.49, added word 2.73, inline code 4.32
    solarized-dark code: lifted inline code 3.60, quick inline code 3.72
    solarized-dark info: surface 4.08, lifted surface 3.40, quick surface 3.51, added line 3.45
    solarized-dark info: removed line 3.92, added word 2.38
    solarized-dark muted: lifted surface 4.05, quick surface 4.18, lifted selected 3.44, menu 3.76
    solarized-dark muted: added line 4.01, added word 2.77
    solarized-dark ok: lifted surface 3.90, quick surface 4.03, raised 4.33
    solarized-dark selected: hover 1.02
    solarized-dark text: lifted selected 4.18, quick selected 4.31, menu row 4.04
    solarized-dark text: window chosen 4.45, button hover 4.42
    solarized-dark text_2: lifted selected 4.14, quick selected 4.27, menu row 4.00, added word 3.41
    solarized-dark violet: surface 3.30, added line 2.79, removed line 3.17, added word 1.93
    solarized-dark violet: removed word 2.60, quick surface 2.84
    solarized-light accent_text: tint on outgoing_surface 4.22
    solarized-light attention_text: panel 4.07, quick panel 4.37, status row 3.47
    solarized-light attention_text: tint in status row 3.07, attention tint 4.00
    solarized-light attention_text: attention tint on hover 3.31
    solarized-light code: surface 4.27, added line 3.71, removed line 3.76, added word 2.76
    solarized-light code: removed word 2.83, inline code 4.00, lifted panel 3.76
    solarized-light info: surface 3.41, added line 2.96, removed line 3.00, added word 2.21
    solarized-light info: removed word 2.26
    solarized-light muted: surface 4.30, selected 3.40, status row 3.23, tint in status row 2.85
    solarized-light muted: status row hover 2.91, added line 3.73, removed line 3.78
    solarized-light muted: added word 2.78, removed word 2.84
    solarized-light text: selected 4.36, tab well 4.41, status row 4.14, tab well hover 4.16
    solarized-light text: window chosen 4.30, tab well chosen 3.96, segment chosen 4.34
    solarized-light text: status row hover 3.73
    solarized-light text_2: selected 4.36, tab well 4.41, status row 4.14, tab well hover 4.16
    solarized-light text_2: added word 3.56, removed word 3.64
    solarized-light violet: surface 4.21, added line 3.66, removed line 3.71, added word 2.73
    solarized-light violet: removed word 2.79
    tokyo-night accent: menu 2.84
    tokyo-night muted: surface 4.42, lifted surface 3.92, quick surface 4.07, lifted selected 3.22
    tokyo-night muted: quick selected 3.34, tint in status row 3.45, menu 3.37, menu row 2.83
    tokyo-night muted: added line 3.67, removed line 3.88
    tokyo-night ok: lifted surface 4.49, apart from info 2.84
    tokyo-night text_2: lifted hover 4.13, quick hover 4.29, lifted selected 3.70
    tokyo-night text_2: quick selected 3.84, menu 4.14, menu row 3.48, window hover 4.33
    tokyo-night text_2: added word 3.70, removed word 4.11
";

/// A token's colour, or a ground made of several, as it is seen.
fn seen(c: &Colors, name: &str) -> Rgba {
    let foot = mix(c.chrome, c.accent, c.chrome_fade);
    // The pinned tabs' block at the window's top, the status row at its foot.
    let (tabs, status) = (over(c.well, c.chrome), over(c.well, foot));
    let wash = |a: f32, under: Rgba| over(Rgba { a, ..c.text }, under);
    match name {
        "surface" => c.surface,
        "hover" => c.hover,
        "selected" => c.selected,
        "panel" => c.panel,
        "field" => c.field,
        "raised" => c.raised,
        "raised_hover" => c.raised_hover,
        "chrome" => c.chrome,
        "menu" => c.menu,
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
        "foot" => foot,
        "window hover" => wash(c.wash, c.chrome),
        "window chosen" => wash(c.wash_strong, c.chrome),
        "tab well" => tabs,
        "tab well hover" => wash(c.wash, tabs),
        "tab well chosen" => wash(c.wash_strong, tabs),
        "status row" => status,
        "status row hover" => wash(c.wash_strong, status),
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
        "tint in status row" => over(c.accent_soft, status),
        "attention tint" => over(c.attention_soft, c.surface),
        "attention tint on hover" => over(c.attention_soft, c.hover),
        "inline code" => mix(c.surface, c.text, 0.05),
        "added line" => over(c.added_wash, c.surface),
        "added word" => over(c.added_strong, over(c.added_wash, c.surface)),
        "removed line" => over(c.removed_wash, c.surface),
        "removed word" => over(c.removed_strong, over(c.removed_wash, c.surface)),
        _ => panic!("no colour is named {name}"),
    }
}

/// How far apart two colours look, in hundredths of OKLab's unit.
fn distance(one: Rgba, other: Rgba) -> f32 {
    let lab = |colour: Rgba| {
        let [r, g, b] = [colour.r, colour.g, colour.b].map(|c| {
            if c <= 0.040_45 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        let l = (0.412_221_5 * r + 0.536_332_5 * g + 0.051_446 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_397 * b).cbrt();
        let s = (0.088_302_5 * r + 0.281_718_8 * g + 0.629_978_7 * b).cbrt();
        [
            0.210_454_3 * l + 0.793_617_8 * m - 0.004_072 * s,
            1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            0.025_904 * l + 0.782_771_8 * m - 0.808_675_8 * s,
        ]
    };
    let (one, other) = (lab(one), lab(other));
    let square = |at: usize| (one[at] - other[at]).powi(2);
    100.0 * (square(0) + square(1) + square(2)).sqrt()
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
    let tables = [WORDS, SHAPES, STATES];
    for row in tables.iter().flat_map(|table| table.trim().lines()) {
        let mut cells = row.split('|').map(str::trim);
        let mut cell = || cells.next().expect(row);
        let (colours, grounds, least, on) = (cell(), cell(), cell(), cell());
        let least: f32 = least.parse().expect(row);
        for colour in colours.split(", ") {
            for ground in grounds.split(", ") {
                let mut drawn = Vec::new();
                for (page, c) in pages.iter().filter(|(page, _)| on.contains(page)) {
                    let pair = (seen(c, colour), seen(c, ground));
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
                let now = distance(seen(c, one), seen(c, other));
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
    let lists = [KEPT, NOT_YET];
    for line in lists.iter().flat_map(|list| list.trim().lines()) {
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
