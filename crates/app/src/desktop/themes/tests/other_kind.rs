//! What a theme of a surface and a text gets over a bundled one of the other
//! kind: light over a dark one, dark over a light one.

use super::*;
use crate::desktop::{
    components::{mix, over},
    reads::luminance,
};

/// A surface and a text of the other kind than the bundled `parent`, and ones
/// of its own.
fn panes(parent: &str) -> [[&'static str; 2]; 2] {
    let (light, dark) = (["#fafafa", "#222222"], ["#101010", "#eeeeee"]);
    if resolve(parent).unwrap().light {
        [dark, light]
    } else {
        [light, dark]
    }
}

fn over_parent(parent: &str, [surface, text]: [&str; 2]) -> String {
    serde_json::json!({ "extends": parent, "color": { "surface": surface, "text": text } })
        .to_string()
}

/// Everything `wrong` finds in the themes of the other kind over each bundled one.
fn none_over_the_bundled(wrong: impl Fn(&str, &Design) -> Vec<String>) {
    none_over(BUNDLED.iter().map(|(id, _)| *id), wrong);
}

fn none_over<'a>(
    parents: impl Iterator<Item = &'a str>,
    wrong: impl Fn(&str, &Design) -> Vec<String>,
) {
    let mut all = Vec::new();
    for parent in parents {
        let theme = resolve_text("mine", &over_parent(parent, panes(parent)[0])).unwrap();
        let found = wrong(parent, &theme);
        all.extend(found.into_iter().map(|what| format!("{parent}: {what}")));
    }
    assert!(all.is_empty(), "{}", all.join("\n"));
}

#[test]
fn coloured_lines_show_in_a_terminal_that_turned() {
    none_over_the_bundled(|parent, theme| {
        let light =
            |theme: &Design| luminance(theme.terminal.background) > luminance(theme.terminal.text);
        if light(theme) == light(&resolve(parent).unwrap()) {
            return Vec::new();
        }
        // Black and white, each with its bright one, are near one ground or the other.
        let coloured = (0..16).filter(|at| !matches!(at % 8, 0 | 7));
        coloured
            .map(|at| (at, theme.terminal.palette[at]))
            .map(|(at, line)| (at, contrast(line, theme.terminal.background)))
            .filter(|(_, ratio)| *ratio < 3.0)
            .map(|(at, ratio)| format!("colour {at} has {ratio:.2}"))
            .collect()
    });
}

#[test]
fn the_cursor_shows_in_its_terminal() {
    none_over_the_bundled(|_, theme| {
        let ratio = contrast(theme.terminal.cursor, theme.terminal.background);
        let wrong = ratio < 3.0;
        wrong.then(|| format!("{ratio:.2}")).into_iter().collect()
    });
}

#[test]
fn rules_and_edges_stay_quiet() {
    // Those of the bundled themes themselves have at most 1.8:1.
    none_over_the_bundled(|_, theme| {
        let c = &theme.colors;
        [
            ("line", c.line, c.surface),
            ("line_strong", c.line_strong, c.surface),
            ("menu_line", c.menu_line, c.menu),
            ("outgoing_border", c.outgoing_border, c.outgoing_surface),
        ]
        .into_iter()
        .map(|(name, line, ground)| (name, contrast(line, ground)))
        .filter(|(_, ratio)| *ratio > 2.0)
        .map(|(name, ratio)| format!("{name} has {ratio:.2}"))
        .collect()
    });
}

#[test]
fn names_read_on_the_status_row() {
    none_over_the_bundled(|_, theme| {
        let c = &theme.colors;
        let row = over(c.well, mix(c.chrome, c.accent, c.chrome_fade));
        let ratio = contrast(c.text_2, row);
        let wrong = ratio < 4.5;
        wrong.then(|| format!("{ratio:.2}")).into_iter().collect()
    });
}

#[test]
fn line_numbers_show_on_changed_lines() {
    none_over_the_bundled(|_, theme| {
        let c = &theme.colors;
        [("added", c.added_wash), ("removed", c.removed_wash)]
            .into_iter()
            .map(|(line, wash)| (line, contrast(c.faint, over(wash, c.surface))))
            .filter(|(_, ratio)| *ratio < 2.9)
            .map(|(line, ratio)| format!("{ratio:.2} on a line {line}"))
            .collect()
    });
}

#[test]
fn a_theme_of_the_first_kind_gets_what_follows_from_its_colours_back() {
    // Over one of the other kind it has what it would have without that one.
    let mut wrong = Vec::new();
    for (parent, _) in BUNDLED {
        let [other, own] = panes(parent);
        save("middle", &over_parent(parent, other)).unwrap();
        let theme = |parent: &str| resolve_text("mine", &over_parent(parent, own)).unwrap();
        let (now, without) = (theme("middle"), theme(parent));
        let made = |c: &design::Colors| {
            [
                ("well", c.well),
                ("accent_soft", c.accent_soft),
                ("focus", c.focus),
                ("focus_halo", c.focus_halo),
                ("attention_soft", c.attention_soft),
            ]
        };
        for ((name, now), (_, first)) in made(&now.colors).into_iter().zip(made(&without.colors)) {
            if now != first {
                let (now, first) = (design::to_hex(now), design::to_hex(first));
                wrong.push(format!("{parent}: {name} is {now}, without it {first}"));
            }
        }
        // Not its ground and text: a pair that reads stays, whoever left it.
        let (terminal, first) = (now.terminal, without.terminal);
        if terminal.palette != first.palette {
            wrong.push(format!("{parent}: the terminal has another palette"));
        }
        if terminal.cursor != first.cursor {
            wrong.push(format!("{parent}: the terminal has another cursor"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn states_and_code_show_on_the_pane() {
    // Over Dark and Light too, whose own nobody's file chose.
    let parents = ["dark", "light"].into_iter();
    none_over(
        parents.chain(BUNDLED.iter().map(|(id, _)| *id)),
        |_, theme| {
            let c = &theme.colors;
            [
                ("accent", c.accent, 3.0),
                ("attention", c.attention, 3.0),
                ("green", c.green, 3.0),
                ("ok", c.ok, 4.5),
                ("info", c.info, 4.5),
                ("violet", c.violet, 4.5),
                ("code", c.code, 4.5),
            ]
            .into_iter()
            .map(|(name, colour, least)| (name, contrast(colour, c.surface), least))
            .filter(|(_, ratio, least)| ratio < least)
            .map(|(name, ratio, _)| format!("{name} has {ratio:.2}"))
            .collect()
        },
    );
}

#[test]
fn an_accent_somebody_chose_keeps_its_hue() {
    // Made only darker or lighter, its red, green and blue stay in their order.
    let order = |c: gpui::Rgba| [c.r > c.g, c.g > c.b, c.b > c.r];
    none_over_the_bundled(|parent, theme| {
        let (now, chosen) = (theme.colors.accent, resolve(parent).unwrap().colors.accent);
        let wrong = order(now) != order(chosen);
        let hex = design::to_hex;
        let what = || format!("{} is now {}", hex(chosen), hex(now));
        wrong.then(what).into_iter().collect()
    });
}

#[test]
fn a_themes_own_window_never_gets_a_block_that_hides_its_names() {
    // The block the status row and the pinned tabs lie in is on the window, here
    // of the parent's kind, not on the pane.
    none_over_the_bundled(|parent, _| {
        let [[surface, text], own] = panes(parent);
        let light = own[0] == "#fafafa";
        let chrome = if light { "#e8e8ee" } else { "#2b2b33" };
        let theme = format!(
            r##"{{ "extends": "{parent}", "color": {{ "surface": "{surface}", "text": "{text}",
                "chrome": "{chrome}" }} }}"##
        );
        let c = resolve_text("mine", &theme).unwrap().colors;
        let kept = resolve(parent).unwrap().colors.well;
        let on = |well, window| contrast(c.text_2, over(well, window));
        [c.chrome, mix(c.chrome, c.accent, c.chrome_fade)]
            .into_iter()
            .map(|window| (on(c.well, window), on(kept, window)))
            .filter(|(now, before)| *now < before.min(4.5))
            .map(|(now, before)| format!("names have {now:.2}, on the parent's {before:.2}"))
            .collect()
    });
}

#[test]
fn the_cursor_shows_in_a_terminal_that_keeps_the_first_kind() {
    // Over Light nobody chose the cursor: it follows the accent, which a dark
    // pane gets from Dark. This terminal is light all the same. A file that
    // sets Light's own cursor leaves it following too.
    let set = r##"{ "extends": "light", "terminal": { "cursor": "#a35a16" } }"##;
    save("cursor", set).unwrap();
    for parent in ["dark", "light", "cursor"] {
        let [[surface, text], [ground, words]] = panes(parent);
        let theme = serde_json::json!({
            "extends": parent,
            "color": { "surface": surface, "text": text },
            "terminal": { "background": ground, "text": words },
        });
        let terminal = resolve_text("mine", &theme.to_string()).unwrap().terminal;
        let ratio = contrast(terminal.cursor, terminal.background);
        assert!(ratio >= 3.0, "{parent}: {ratio:.2}");
        // The first kind over it has its own cursor again.
        save("middle", &theme.to_string()).unwrap();
        let first = resolve_text("mine", &over_parent("middle", [ground, words])).unwrap();
        let own = resolve(parent).unwrap().terminal.cursor;
        assert_eq!(first.terminal.cursor, own, "{parent}");
    }
}

#[test]
fn a_window_far_from_the_pane_takes_no_hue_away() {
    // No accent shows on a light or dark pane and on a middle grey at once.
    let order = |c: gpui::Rgba| [c.r > c.g, c.g > c.b, c.b > c.r];
    for chrome in ["#555555", "#9a9a9a"] {
        none_over_the_bundled(|parent, _| {
            let [[surface, text], _] = panes(parent);
            let theme = serde_json::json!({ "extends": parent, "color": {
                "surface": surface, "text": text, "chrome": chrome } });
            let theme = resolve_text("mine", &theme.to_string()).unwrap();
            let (now, chosen) = (theme.colors, resolve(parent).unwrap().colors);
            [
                ("accent", now.accent, chosen.accent),
                ("attention", now.attention, chosen.attention),
            ]
            .into_iter()
            .filter(|(_, now, chosen)| order(*now) != order(*chosen))
            .map(|(name, now, _)| format!("{name} is {} on {chrome}", design::to_hex(now)))
            .collect()
        });
    }
}

#[test]
fn what_follows_from_an_accent_stays_with_the_one_a_theme_sets() {
    let themes = [
        (
            "first",
            r##"{ "color": { "accent": "#e8d44d", "on_accent": "#101010", "focus": "#e8d44d",
                "attention": "#ff9090", "attention_soft": "#ff909060" } }"##,
        ),
        (
            "middle",
            r##"{ "extends": "first", "color": { "surface": "#fafafa", "text": "#222222" } }"##,
        ),
        (
            "last",
            r##"{ "extends": "middle", "color": { "accent": "#1a1a8a", "attention": "#8a1a1a" } }"##,
        ),
    ];
    for (id, theme) in themes {
        save(id, theme).unwrap();
    }
    let last = resolve("last").unwrap().colors;
    // Its own accent in its focus, and words on it that read.
    assert_eq!((last.focus.r, last.focus.b), (last.accent.r, last.accent.b));
    assert!(contrast(last.on_accent, last.accent) >= 4.5);
    // One that sets nothing over it is the same.
    let nothing = resolve_text("mine", r##"{ "extends": "last" }"##).unwrap();
    assert_eq!(nothing.colors, last);
    // A label for it of one kind reads on what the other makes of the accent.
    for (id, theme) in [
        ("label", r##"{ "color": { "on_accent": "#fefefe" } }"##),
        (
            "navy",
            r##"{ "extends": "label", "color": { "surface": "#fafafa", "text": "#222222",
                "accent": "#1a1a8a" } }"##,
        ),
    ] {
        save(id, theme).unwrap();
    }
    let back = over_parent("navy", ["#2e3440", "#eeeeee"]);
    let back = resolve_text("mine", &back).unwrap().colors;
    assert!(contrast(back.on_accent, back.accent) >= 4.5);
}

#[test]
fn the_cursor_shows_in_a_terminal_that_a_theme_turned_alone() {
    // The pane and the accent stay as they were, the cursor followed them. In
    // the last two that was a cursor Light's file set, through a dark theme.
    let first = r##"{ "extends": "light", "terminal": { "cursor": "#a35a16" } }"##;
    let dark = r##"{ "extends": "first", "color": { "surface": "#101010", "text": "#eeeeee" } }"##;
    let pale = r##"{ "extends": "dark-one", "color": { "accent": "#ffe0a0" } }"##;
    for (id, theme) in [("first", first), ("dark-one", dark), ("pale", pale)] {
        save(id, theme).unwrap();
    }
    let (light, dark) = (["#fafafa", "#222222"], ["#101010", "#eeeeee"]);
    for (parent, turned, own) in [
        ("dark", light, dark),
        ("light", dark, light),
        ("dark-one", light, dark),
        ("pale", light, dark),
    ] {
        let over = |parent: &str, [ground, words]: [&str; 2]| {
            serde_json::json!({ "extends": parent,
                "terminal": { "background": ground, "text": words } })
            .to_string()
        };
        save("turned", &over(parent, turned)).unwrap();
        let terminal = resolve("turned").unwrap().terminal;
        let ratio = contrast(terminal.cursor, terminal.background);
        assert!(ratio >= 3.0, "{parent}: {ratio:.2}");
        // Turned back, it is the accent again.
        let back = resolve_text("mine", &over("turned", own)).unwrap().terminal;
        assert_eq!(
            back.cursor,
            resolve(parent).unwrap().terminal.cursor,
            "{parent}"
        );
    }
}

#[test]
fn a_label_chosen_weak_is_back_with_its_fill() {
    let first = r##"{ "color": { "accent": "#ffb86c", "on_accent": "#ffffff",
        "attention": "#ffb0a0", "on_attention": "#ffffff" } }"##;
    save("first", first).unwrap();
    save("middle", &over_parent("first", ["#fafafa", "#222222"])).unwrap();
    let back = over_parent("middle", ["#151619", "#eeeeee"]);
    let (back, first) = (
        resolve_text("mine", &back).unwrap().colors,
        resolve("first").unwrap().colors,
    );
    assert_eq!(back.on_accent, first.on_accent);
    assert_eq!(back.on_attention, first.on_attention);
}

#[test]
fn a_label_reads_on_an_attention_that_a_theme_of_the_other_kind_set() {
    // One Dark's label is dark, for its red. The last theme keeps the green.
    let middle = r##"{ "extends": "one-dark", "color": { "surface": "#fafafa",
        "text": "#222222", "attention": "#2e7d32" } }"##;
    save("middle", middle).unwrap();
    let last = over_parent("middle", ["#101010", "#eeeeee"]);
    let c = resolve_text("mine", &last).unwrap().colors;
    assert!(contrast(c.on_attention, c.attention) >= 4.5);
}

#[test]
fn a_theme_that_sets_nothing_is_the_one_it_extends() {
    save(
        "first",
        r##"{ "extends": "light", "terminal": { "cursor": "#a35a16" } }"##,
    )
    .unwrap();
    for theme in [
        // A label that is its surface, on an accent it gives up.
        r##"{ "extends": "dracula", "color": { "surface": "#fafafa", "text": "#222222",
            "on_accent": "#fafafa" } }"##,
        // A cursor that is its accent, in a terminal that stays light.
        r##"{ "extends": "first", "color": { "surface": "#101010", "text": "#eeeeee" },
            "terminal": { "background": "#fafafa", "text": "#222222" } }"##,
        // A cursor that follows the theme's own accent into such a terminal.
        r##"{ "extends": "first", "color": { "surface": "#101010", "text": "#eeeeee",
            "accent": "#ffe0a0" }, "terminal": { "background": "#fafafa", "text": "#222222" } }"##,
    ] {
        save("parent", theme).unwrap();
        let parent = resolve("parent").unwrap();
        let same = resolve_text("mine", r##"{ "extends": "parent" }"##).unwrap();
        assert_eq!(same.colors, parent.colors, "{theme}");
        assert_eq!(same.terminal, parent.terminal, "{theme}");
    }
}
