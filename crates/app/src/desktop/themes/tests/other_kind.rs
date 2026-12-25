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
fn a_theme_of_the_first_kind_gets_its_block_and_terminal_colours_back() {
    // Over one of the other kind it has what it would have without that one.
    let mut wrong = Vec::new();
    for (parent, _) in BUNDLED {
        let [other, own] = panes(parent);
        save("middle", &over_parent(parent, other)).unwrap();
        let theme = |parent: &str| resolve_text("mine", &over_parent(parent, own)).unwrap();
        let (now, without) = (theme("middle"), theme(parent));
        // The block the pinned tabs lie in.
        let (well, first) = (now.colors.well, without.colors.well);
        if well != first {
            let (well, first) = (design::to_hex(well), design::to_hex(first));
            wrong.push(format!("{parent}: the block is {well}, without it {first}"));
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
