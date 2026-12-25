use super::*;
use crate::desktop::reads::contrast;

mod contrast;
mod other_kind;

#[test]
fn a_theme_setting_retired_tokens_still_loads_and_keeps_the_rest() {
    let theme = r##"{ "color": { "edge": "#232529", "accent": "#112233" },
        "size": { "plan_column": 20, "peer_strip": 30, "browser_sheet": 500 },
        "text": { "step_key": { "size": 11, "weight": 600 } } }"##;
    let design = resolve_text("mine", theme).expect("a 0.4.2 theme loads");
    let accent = resolve_text("mine", r##"{ "color": { "accent": "#112233" } }"##).unwrap();
    assert_eq!(design.colors.accent, accent.colors.accent);
}

#[test]
fn a_theme_that_sets_only_pane_dim_has_what_is_off_as_its_base_has_it() {
    for (base, off) in [("light", 0.8), ("dark", 0.72)] {
        let theme = format!(r##"{{ "extends": "{base}", "color": {{ "pane_dim": 0.5 }} }}"##);
        let c = resolve_text("mine", &theme).expect(base).colors;
        assert_eq!((c.pane_dim, c.off_dim), (0.5, off), "{base}");
    }
}

#[test]
fn a_theme_without_chrome_takes_its_window_from_its_own_colours() {
    let dark = resolve_text(
        "mine",
        r##"{ "color": { "surface": "#000000", "text": "#ffffff" } }"##,
    )
    .unwrap();
    assert_eq!(design::to_hex(dark.colors.chrome), "#171717");
    let light = resolve_text(
        "mine",
        r##"{ "extends": "light", "color": { "ground": "#cccccc" } }"##,
    )
    .unwrap();
    assert_eq!(design::to_hex(light.colors.chrome), "#cccccc");
    let set = resolve_text(
        "mine",
        r##"{ "color": { "surface": "#000000", "chrome": "#123456" } }"##,
    )
    .unwrap();
    assert_eq!(design::to_hex(set.colors.chrome), "#123456");
    // A child of a theme that set its window keeps that window.
    let parent = resolve_text("github-dark", bundled("github-dark").unwrap()).unwrap();
    let child = resolve_text(
        "mine",
        r##"{ "extends": "github-dark", "color": { "text": "#ffffff" } }"##,
    )
    .unwrap();
    assert_eq!(child.colors.chrome, parent.colors.chrome);
}

#[test]
fn a_theme_without_menu_colours_takes_them_from_its_own() {
    let own = resolve_text(
        "mine",
        r##"{ "color": { "surface": "#000000", "text": "#ffffff" } }"##,
    )
    .unwrap();
    assert_eq!(design::to_hex(own.colors.menu), "#242424");
    assert_eq!(design::to_hex(own.colors.menu_line), "#383838");
    let set = resolve_text(
        "mine",
        r##"{ "color": { "surface": "#000000", "text": "#ffffff", "menu": "#123456" } }"##,
    )
    .unwrap();
    assert_eq!(design::to_hex(set.colors.menu), "#123456");
    assert_eq!(set.colors.menu_line, own.colors.menu_line);
}

#[test]
fn a_dark_menu_comes_down_to_where_its_words_read() {
    // At 14 %, as the menu above, this theme's labels would have 4.28:1.
    let soft = resolve_text(
        "mine",
        r##"{ "color": { "surface": "#1c1c1c", "text": "#dcdcdc" } }"##,
    );
    let c = soft.unwrap().colors;
    assert_eq!(design::to_hex(c.menu), "#333333");
    for words in [c.text, c.text_2, c.muted, c.accent_text, c.attention_text] {
        assert!(contrast(words, c.menu) >= 4.5, "{}", design::to_hex(words));
    }
}

#[test]
fn a_menus_words_read_on_a_row_washed_with_a_see_through_text() {
    use crate::desktop::components::over;
    let c = resolve_text(
        "mine",
        r##"{ "color": { "text": "#ffffffaa", "text_2": "#a0a0a0", "muted": "#999999" } }"##,
    )
    .unwrap()
    .colors;
    // As `components::wash` paints it: the text's alpha is replaced.
    let wash = gpui::Rgba {
        a: c.wash_strong,
        ..c.text
    };
    let ratio = contrast(c.text_2, over(wash, c.menu));
    assert!(ratio >= 4.5, "{ratio:.2} on {}", design::to_hex(c.menu));
}

#[test]
fn a_theme_without_raised_colours_takes_them_from_its_own() {
    let own = resolve_text(
        "mine",
        r##"{ "color": { "surface": "#000000", "text": "#ffffff" } }"##,
    )
    .unwrap();
    assert_eq!(design::to_hex(own.colors.raised), "#0d0d0d");
    assert_eq!(design::to_hex(own.colors.raised_hover), "#141414");
}

#[test]
fn a_theme_of_a_few_colours_gets_the_rest_from_them() {
    let read = |text: &str| resolve_text("mine", text).unwrap();
    let dark = &design::builtin(false).colors;
    let blue = read(
        r##"{ "color": { "surface": "#101830", "text": "#d0d8f0", "ok": "#40c0a0",
            "green": "#60e080", "line": "#ff0000" } }"##,
    );
    let c = &blue.colors;
    let hex = design::to_hex;
    // Its panels, fields and rules are blue, its code's green its own.
    for (name, own) in [
        ("ground", c.ground),
        ("panel", c.panel),
        ("field", c.field),
        ("hover", c.hover),
        ("selected", c.selected),
        ("line_strong", c.line_strong),
        ("muted", c.muted),
    ] {
        assert!(own.b > own.r + 0.05, "{name}: {}", hex(own));
    }
    assert_eq!(hex(c.code_string), "#60e080");
    assert_eq!(hex(c.added_wash), "#40c0a021");
    assert_eq!(hex(blue.terminal.background), "#101830");
    // What it set is kept, and what follows from nothing it set.
    assert_eq!(hex(c.line), "#ff0000");
    assert_eq!(c.accent_soft, dark.accent_soft);
    assert_eq!(c.removed_wash, dark.removed_wash);
    // An accent too dark to read is only lightened as text.
    let deep = read(r##"{ "color": { "accent": "#0000ff" } }"##).colors;
    assert!(contrast(deep.accent_text, deep.surface) >= 4.5);
    assert!(deep.accent_text.b > 0.99 && deep.accent_text.r == deep.accent_text.g);
}

#[test]
fn a_theme_whose_type_does_not_fit_its_colours_still_reads() {
    let palette = |light: bool| design::builtin(light).terminal.palette;
    for (text, light) in [
        (
            r##"{ "color": { "surface": "#ffffff", "text": "#222222" } }"##,
            true,
        ),
        (
            r##"{ "extends": "light", "color": { "surface": "#1e1e2e", "text": "#dddddd" } }"##,
            false,
        ),
    ] {
        let theme = resolve_text("mine", text).unwrap();
        assert_eq!(theme.terminal.palette, palette(light), "{text}");
        let c = theme.colors;
        for (name, words, ground) in [
            ("accent_text", c.accent_text, c.surface),
            ("attention_text", c.attention_text, c.surface),
            ("code_string", c.code_string, c.surface),
            ("code_number", c.code_number, c.surface),
            ("muted", c.muted, c.surface),
            ("text on field", c.text, c.field),
            ("text on raised", c.text, c.raised),
            ("text on menu", c.text, c.menu),
        ] {
            let ratio = contrast(words, ground);
            assert!(ratio >= 4.5, "{text}: {name} {ratio:.2}");
        }
    }
    // A dark terminal beside light panes keeps the dark colours, also those of
    // a parent, which a light terminal does not.
    let dark_terminal = r##"{ "color": { "surface": "#ffffff", "text": "#222222" },
        "terminal": { "background": "#101010", "text": "#eeeeee" } }"##;
    let theme = resolve_text("mine", dark_terminal).unwrap();
    assert_eq!(theme.terminal.palette, palette(false));
    for (surface, words, light) in [("#101010", "#eeeeee", false), ("#ffffff", "#222222", true)] {
        let child = format!(
            r##"{{ "extends": "nord", "terminal": {{ "background": "{surface}", "text": "{words}" }} }}"##
        );
        let kept = resolve("nord").unwrap().terminal.palette;
        let expected = if light { palette(true) } else { kept };
        let theme = resolve_text("mine", &child).unwrap();
        assert_eq!(theme.terminal.palette, expected, "{child}");
    }
}

#[test]
fn a_theme_of_the_other_kind_gets_its_menu_and_terminal_from_its_own_colours() {
    let mut wrong = Vec::new();
    for (parent, _) in BUNDLED {
        let (surface, text) = if resolve(parent).unwrap().light {
            ("#101010", "#eeeeee")
        } else {
            ("#fafafa", "#222222")
        };
        let own = format!(
            r##"{{ "extends": "{parent}", "color": {{ "surface": "{surface}", "text": "{text}" }} }}"##
        );
        let theme = resolve_text("mine", &own).unwrap();
        let on_menu = contrast(theme.colors.text, theme.colors.menu);
        if on_menu < 4.5 {
            wrong.push(format!("{parent}: text on the menu {on_menu:.2}"));
        }
        // These two chose a text or a ground for their terminal alone.
        let chose = ["solarized-dark", "tokyo-night"].contains(parent);
        let ground = design::to_hex(theme.terminal.background);
        if !chose && ground != surface {
            wrong.push(format!("{parent}: the terminal lies on {ground}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_theme_of_a_surface_and_a_text_has_words_that_read_over_every_bundled_one() {
    let mut wrong = Vec::new();
    for (parent, _) in BUNDLED {
        for (surface, text) in [("#fafafa", "#222222"), ("#101010", "#eeeeee")] {
            let own = format!(
                r##"{{ "extends": "{parent}", "color": {{ "surface": "{surface}", "text": "{text}" }} }}"##
            );
            let c = resolve_text("mine", &own).unwrap().colors;
            let foot = crate::desktop::components::mix(c.chrome, c.accent, c.chrome_fade);
            for (name, words, ground, least) in [
                ("text_2", c.text_2, c.surface, 4.5),
                ("text_2 on the window", c.text_2, c.chrome, 4.5),
                ("text_2 at the window's foot", c.text_2, foot, 4.5),
                ("muted", c.muted, c.surface, 4.5),
                ("accent_text", c.accent_text, c.surface, 4.5),
                ("attention_text", c.attention_text, c.surface, 4.5),
                ("code_string", c.code_string, c.surface, 4.5),
                ("code_number", c.code_number, c.surface, 4.5),
                ("faint", c.faint, c.surface, 3.0),
                ("text on the window", c.text, c.chrome, 4.5),
                ("text on a panel", c.text, c.panel, 4.5),
                ("text on a field", c.text, c.field, 4.5),
                ("text on a row pointed at", c.text, c.hover, 4.5),
                ("text on a chosen row", c.text, c.selected, 4.5),
            ] {
                let ratio = contrast(words, ground);
                if ratio < least {
                    wrong.push(format!("{surface} over {parent}: {name} {ratio:.2}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The colours `first` chose that a theme with `own` over `parent`, which is
/// `first` or extends it, leaves out and has otherwise.
fn given_up(first: &str, parent: &str, own: &[(&str, &str)]) -> Vec<String> {
    let colors: serde_json::Map<String, serde_json::Value> = own
        .iter()
        .map(|(name, hex)| ((*name).to_owned(), (*hex).into()))
        .collect();
    let theme = serde_json::json!({ "extends": parent, "color": colors }).to_string();
    let theme = overlay(&theme, "mine", &mut vec!["mine".into()]).unwrap();
    let first = table(first, &mut Vec::new()).unwrap();
    let open = made::open(&first.table, &first.set);
    let mut moved: Vec<String> = first
        .set
        .keys()
        .filter(|name| !open.iter().any(|rule| rule.name == name.as_str()))
        .filter_map(|name| name.strip_prefix("color."))
        .filter(|name| !colors.contains_key(*name))
        .filter(|name| theme.table["color"][*name] != first.table["color"][*name])
        .map(str::to_owned)
        .collect();
    moved.sort();
    moved
}

#[test]
fn a_colour_a_parent_chose_is_kept_unless_the_other_kind_cannot_read_it() {
    // Its labels have 3.3:1 on purpose.
    save(
        "dim",
        r##"{ "color": { "surface": "#1a1b1e", "muted": "#6a6d74" } }"##,
    )
    .unwrap();
    for (parent, own) in [
        ("dim", &[("surface", "#202226")][..]),
        ("nord", &[("surface", "#343b49"), ("text", "#ffffff")]),
        // Dracula's names do not read on this window.
        ("dracula", &[("chrome", "#9a9a9a")]),
        ("github-light", &[("surface", "#e8e8e8")]),
    ] {
        assert_eq!(given_up(parent, parent, own), [""; 0], "{parent}");
    }
    for (parent, _) in BUNDLED {
        let own = if resolve(parent).unwrap().light {
            [("surface", "#fafafa"), ("text", "#222222")]
        } else {
            [("surface", "#101010"), ("text", "#eeeeee")]
        };
        assert_eq!(given_up(parent, parent, &own), [""; 0], "{parent}");
    }
    // A light theme's dark window does in a dark one over it.
    save(
        "barred",
        r##"{ "extends": "light", "color": { "chrome": "#2b2b33" } }"##,
    )
    .unwrap();
    let own = [("surface", "#101010"), ("text", "#eeeeee")];
    assert!(!given_up("barred", "barred", &own).contains(&"chrome".into()));
    // Dracula's quiet shapes show on a light pane too, its words do not.
    let own = [("surface", "#fafafa"), ("text", "#222222")];
    let light = given_up("dracula", "dracula", &own);
    assert!(light.contains(&"muted".into()) && !light.contains(&"faint".into()));
}

#[test]
fn a_light_theme_of_a_soft_text_keeps_no_dark_ground() {
    use crate::desktop::reads::luminance;
    let soft =
        r##"{ "extends": "dracula", "color": { "surface": "#fdf6e3", "text": "#657b83" } }"##;
    let c = resolve_text("mine", soft).unwrap().colors;
    for (name, ground) in [("ground", c.ground), ("panel", c.panel), ("field", c.field)] {
        assert!(luminance(ground) > luminance(c.text), "{name}");
    }
}

#[test]
fn a_themes_own_window_never_gets_words_that_read_worse_than_its_parents() {
    // No word reads on a light pane and a dark window at once.
    let mut wrong = Vec::new();
    for (parent, _) in BUNDLED {
        let over = table(parent, &mut Vec::new()).unwrap();
        let open = made::open(&over.table, &over.set);
        let (surface, text, chrome) = if over.light {
            ("#101010", "#eeeeee", "#e8e8ee")
        } else {
            ("#fafafa", "#222222", "#2b2b33")
        };
        let pane = format!(r##""surface": "{surface}", "text": "{text}""##);
        let window = format!(r##""chrome": "{chrome}""##);
        let middle = format!(r##"{{ "extends": "{parent}", "color": {{ {pane} }} }}"##);
        save("middle", &middle).unwrap();
        let p = over.design().unwrap().colors;
        // Set beside the pane, or by a theme over the one with the pane.
        for own in [
            format!(r##"{{ "extends": "{parent}", "color": {{ {pane}, {window} }} }}"##),
            format!(r##"{{ "extends": "middle", "color": {{ {window} }} }}"##),
        ] {
            let c = resolve_text("mine", &own).unwrap().colors;
            let foot = crate::desktop::components::mix(c.chrome, c.accent, c.chrome_fade);
            for (name, words, kept, least) in [
                ("color.text_2", c.text_2, p.text_2, 4.5),
                ("color.muted", c.muted, p.muted, 3.5),
                ("color.accent_text", c.accent_text, p.accent_text, 3.5),
                (
                    "color.attention_text",
                    c.attention_text,
                    p.attention_text,
                    3.5,
                ),
                ("color.accent", c.accent, p.accent, 3.0),
                ("color.attention", c.attention, p.attention, 3.0),
                ("color.ok", c.ok, p.ok, 3.0),
            ] {
                // Only words the parent chose can be better than those made.
                if !over.set.contains_key(name) || open.iter().any(|rule| rule.name == name) {
                    continue;
                }
                for ground in [c.chrome, foot] {
                    let (now, before) = (contrast(words, ground), contrast(kept, ground));
                    if now < before.min(least) {
                        wrong.push(format!(
                            "{parent}: {name} {now:.2}, was {before:.2}, in {own}"
                        ));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_colour_set_by_a_theme_of_the_same_kind_is_kept_through_the_chain() {
    for dark in ["dracula", "one-dark"] {
        // A light theme that chose a dark window, and names too soft to read.
        let middle = format!(
            r##"{{ "extends": "{dark}", "color": {{ "surface": "#fafafa", "text": "#222222",
                "chrome": "#2b2b33", "text_2": "#8a8a8a" }} }}"##
        );
        save("middle", &middle).unwrap();
        let light = r##"{ "extends": "middle", "color": { "surface": "#f0f0f0" } }"##;
        let c = resolve_text("mine", light).unwrap().colors;
        assert_eq!(design::to_hex(c.chrome), "#2b2b33", "{dark}");
        assert_eq!(design::to_hex(c.text_2), "#8a8a8a", "{dark}");
        // What the middle one gave up of the dark theme does not come back. Its
        // labels stay, for the dark window.
        for (name, words, ground) in [
            ("code_string", c.code_string, c.surface),
            ("text on a field", c.text, c.field),
            ("text on a chosen row", c.text, c.selected),
        ] {
            let ratio = contrast(words, ground);
            assert!(ratio >= 4.5, "{dark}: {name} {ratio:.2}");
        }
    }
    // Over a theme of the other kind, one of the first kind has it all again.
    let (light, dark) = (["#fafafa", "#222222"], ["#101010", "#eeeeee"]);
    for (first, [surface, text], own) in [("dracula", light, dark), ("github-light", dark, light)] {
        let middle = format!(
            r##"{{ "extends": "{first}", "color": {{ "surface": "{surface}", "text": "{text}" }} }}"##
        );
        save("middle", &middle).unwrap();
        let own = [("surface", own[0]), ("text", own[1])];
        assert_eq!(given_up(first, "middle", &own), [""; 0], "{first}");
        let nothing = r##"{ "extends": "middle" }"##;
        let same = overlay(nothing, "mine", &mut vec!["mine".into()]).unwrap();
        let middle = table("middle", &mut Vec::new()).unwrap();
        assert_eq!(same.table, middle.table, "{first}");
    }
}

#[test]
fn a_bundled_themes_terminal_has_the_text_of_its_panes() {
    // Only then does a theme over it that sets a text get it in its terminal
    // too. Solarized Dark chose another for its terminal.
    let parted: Vec<_> = BUNDLED
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| {
            let theme = resolve(id).unwrap();
            theme.terminal.text != theme.colors.text
        })
        .collect();
    assert_eq!(parted, ["solarized-dark"]);
}

#[test]
fn a_terminal_with_one_half_chosen_stays_readable() {
    // Each theme's terminal, as ground and text.
    for (text, ground, words) in [
        // The other half stays where the theme's own would not read with it,
        (
            r##"{ "color": { "surface": "#ffffff", "text": "#000000" },
                "terminal": { "background": "#000000" } }"##,
            "#000000",
            "#ffffff",
        ),
        (
            r##"{ "color": { "surface": "#ffffff", "text": "#000000" },
                "terminal": { "text": "#ffffff" } }"##,
            "#18191d",
            "#ffffff",
        ),
        // also where a parent's file chose it, as Solarized Dark's its text,
        (
            r##"{ "extends": "solarized-dark",
                "color": { "surface": "#ffffff", "text": "#000000" } }"##,
            "#002b36",
            "#839496",
        ),
        // or one that reads takes its place, here Light's,
        (
            r##"{ "color": { "surface": "#ffffff", "text": "#757575" },
                "terminal": { "background": "#f8f8f8" } }"##,
            "#f8f8f8",
            "#2f3033",
        ),
        // but nothing moves in a theme that leaves the pair alone, as here over
        // Solarized Dark, whose terminal has a text of its own,
        (
            r##"{ "extends": "solarized-dark", "color": { "accent": "#000000" } }"##,
            "#002b36",
            "#839496",
        ),
        // nor beside a dim text chosen on purpose, 4.1:1,
        (
            r##"{ "terminal": { "text": "#7a7a7a" } }"##,
            "#18191d",
            "#7a7a7a",
        ),
        (
            r##"{ "terminal": { "background": "#101010" } }"##,
            "#101010",
            "#ffffff",
        ),
        // nor for a see-through text's alpha: it gets the ground its colour
        // needs, and keeps it,
        (
            r##"{ "extends": "dark", "terminal": { "text": "#00000060" } }"##,
            "#f8f7f4",
            "#00000060",
        ),
        (
            r##"{ "extends": "light", "terminal": { "text": "#00000060" } }"##,
            "#f8f7f4",
            "#00000060",
        ),
        // and a pair chosen whole stays as written,
        (
            r##"{ "terminal": { "background": "#00000080", "text": "#ffffff30" } }"##,
            "#00000080",
            "#ffffff30",
        ),
        // and the other half follows where it reads.
        (
            r##"{ "color": { "surface": "#101830", "text": "#d0d8f0" },
                "terminal": { "background": "#000000" } }"##,
            "#000000",
            "#d0d8f0",
        ),
    ] {
        let terminal = resolve_text("mine", text).unwrap().terminal;
        assert_eq!(design::to_hex(terminal.background), ground, "{text}");
        assert_eq!(design::to_hex(terminal.text), words, "{text}");
    }
}

#[test]
fn words_read_where_the_themes_own_colours_give_little_contrast() {
    // Neither a middle grey nor white reads on Dark's accent or attention.
    let grey = r##"{ "color": { "surface": "#555555", "text": "#ffffff" } }"##;
    let c = resolve_text("mine", grey).unwrap().colors;
    assert!(contrast(c.on_accent, c.accent) >= 4.5);
    assert!(contrast(c.on_attention, c.attention) >= 4.5);
    // Text that only just reads leaves nothing to dim.
    let dim = r##"{ "color": { "text": "#888888" } }"##;
    let c = resolve_text("mine", dim).unwrap().colors;
    assert!(contrast(c.text_2, c.surface) >= 4.5);
    // Unselected tab names stand on the window, down to its foot.
    let dim = r##"{ "color": { "text": "#999999" } }"##;
    let c = resolve_text("mine", dim).unwrap().colors;
    let foot = crate::desktop::components::mix(c.chrome, c.accent, c.chrome_fade);
    for ground in [c.surface, c.chrome, foot] {
        assert!(contrast(c.text_2, ground) >= 4.5);
    }
    // They follow the text, not the accent the foot fades toward.
    let accent = r##"{ "color": { "accent": "#ffffff" } }"##;
    let c = resolve_text("mine", accent).unwrap().colors;
    assert_eq!(c.text_2, design::builtin(false).colors.text_2);
}

#[test]
fn quiet_shapes_show_on_the_window_but_never_outshine_muted_words() {
    // The plain step from this pane has 2.6:1 on it.
    let low = r##"{ "color": { "surface": "#1a1b26", "text": "#a9b1d6" } }"##;
    let c = resolve_text("mine", low).unwrap().colors;
    let foot = crate::desktop::components::mix(c.chrome, c.accent, c.chrome_fade);
    assert!(contrast(c.faint, c.surface) >= 3.0);
    assert!(contrast(c.faint, foot) >= 2.4);
    // A changed line's number is drawn in it too.
    for wash in [c.added_wash, c.removed_wash] {
        let line = crate::desktop::components::over(wash, c.surface);
        assert!(contrast(c.faint, line) >= 2.9);
    }
    // On a window of a middle tone no quiet colour shows.
    let middle =
        r##"{ "color": { "surface": "#ffffff", "text": "#222222", "chrome": "#705697" } }"##;
    let c = resolve_text("mine", middle).unwrap().colors;
    assert_eq!(c.faint, c.muted);
    // Beside labels dimmer than itself it is no brighter than they are,
    // whether it is made anew or the parent's.
    for dim in [
        r##"{ "color": { "surface": "#101010", "muted": "#505050" } }"##,
        r##"{ "color": { "muted": "#505050" } }"##,
    ] {
        let c = resolve_text("mine", dim).unwrap().colors;
        assert_eq!(c.faint, c.muted, "{dim}");
    }
}

#[test]
fn colours_a_theme_inherits_show_on_the_grounds_it_changes() {
    // It leaves surface and text alone, so neither colour is made anew.
    let grounds = r##"{ "color": { "chrome": "#555555", "added_wash": "#00ff0033" } }"##;
    let c = resolve_text("mine", grounds).unwrap().colors;
    let foot = crate::desktop::components::mix(c.chrome, c.accent, c.chrome_fade);
    let line = crate::desktop::components::over(c.added_wash, c.surface);
    for (name, colour, ground, least) in [
        ("faint at the foot", c.faint, foot, 2.4),
        ("faint on an added line", c.faint, line, 2.9),
        ("text_2 on chrome", c.text_2, c.chrome, 4.5),
        ("text_2 at the foot", c.text_2, foot, 4.5),
    ] {
        let ratio = contrast(colour, ground);
        assert!(ratio >= least, "{name}: {ratio:.2} < {least}");
    }
    // One that still shows stays, and so does one a file chose.
    for kept in [
        r##"{ "color": { "chrome": "#222327" } }"##,
        r##"{ "color": { "chrome": "#555555", "faint": "#70747d" } }"##,
    ] {
        let c = resolve_text("mine", kept).unwrap().colors;
        assert_eq!(c.faint, design::builtin(false).colors.faint, "{kept}");
    }
}

#[test]
fn a_child_theme_remakes_what_its_parent_did_not_choose() {
    // Nord's file writes its tints as the rules make them, its window not.
    let nord = resolve("nord").unwrap().colors;
    let child = resolve_text(
        "mine",
        r##"{ "extends": "nord", "color": { "accent": "#a0ffa0", "text": "#ffffff" } }"##,
    )
    .unwrap()
    .colors;
    assert_eq!(design::to_hex(child.accent_soft), "#a0ffa024");
    assert_eq!(design::to_hex(child.focus), "#a0ffa073");
    assert_eq!(child.chrome, nord.chrome);
    assert_eq!(child.panel, nord.panel);
    // Tokyo Night's words on its accent are its text, which do not read on a
    // light accent.
    let child = resolve_text(
        "mine",
        r##"{ "extends": "tokyo-night", "color": { "accent": "#e0af68" } }"##,
    )
    .unwrap()
    .colors;
    assert!(contrast(child.on_accent, child.accent) >= 4.5);
}

#[test]
fn a_label_a_parent_chose_is_made_again_where_it_no_longer_reads() {
    // Nord's own is dark, for its red. This red is darker.
    let deep = r##"{ "extends": "nord", "color": { "attention": "#8f3040" } }"##;
    let child = resolve_text("mine", deep).unwrap().colors;
    assert!(contrast(child.on_attention, child.attention) >= 4.5);
}

#[test]
fn a_label_a_parent_chose_stays_where_it_still_reads() {
    let nord = resolve("nord").unwrap().colors;
    let pale = r##"{ "extends": "nord", "color": { "attention": "#cf898f" } }"##;
    let child = resolve_text("mine", pale).unwrap().colors;
    assert_eq!(child.on_attention, nord.on_attention);
}

#[test]
fn a_themes_own_accent_reads_as_words_on_its_tint() {
    // This purple nearly reads on Nord's pane, but not on its own tint.
    let own = r##"{ "extends": "nord", "color": { "accent": "#b48ead" } }"##;
    let c = resolve_text("mine", own).unwrap().colors;
    assert!(
        c.accent_text.r > c.accent_text.g,
        "Nord's blue is still there"
    );
    for under in [c.surface, c.raised, c.panel] {
        let tint = crate::desktop::components::over(c.accent_soft, under);
        assert!(contrast(c.accent_text, tint) >= 4.5);
    }
    // A title bar or a sidebar far from the pane does not pull them along.
    for far in [
        r##""ground": "#2c2c2c""##,
        r##""panel": "#2c2c2c""##,
        r##""panel": "#8fa8c8""##,
    ] {
        let text = format!(
            r##"{{ "extends": "light", "color": {{ "surface": "#ffffff",
                "accent": "#007acc", {far} }} }}"##
        );
        let c = resolve_text("mine", &text).unwrap().colors;
        let tint = crate::desktop::components::over(c.accent_soft, c.surface);
        assert!(contrast(c.accent_text, tint) >= 4.5, "{far}");
        assert!(contrast(c.accent_text, c.surface) < 6.0, "{far}");
    }
}

#[test]
fn words_are_read_on_a_see_through_card_as_it_is_seen() {
    // Dark's gold reads on its tint on either of these.
    for own in [r##""panel": "#00000010""##, r##""raised": "#ffffff10""##] {
        let text = format!(r##"{{ "color": {{ {own} }} }}"##);
        let c = resolve_text("mine", &text).unwrap().colors;
        let dark = &design::builtin(false).colors;
        assert_eq!(c.accent_text, dark.accent_text, "{own}");
    }
}

#[test]
fn a_themes_own_attention_reads_as_words_on_its_tint_and_on_cards() {
    // Made to read on the pane alone, neither would on its own tint.
    for (parent, own) in [("nord", "#d08770"), ("light", "#e5484d")] {
        let own = format!(r##"{{ "extends": "{parent}", "color": {{ "attention": "{own}" }} }}"##);
        let c = resolve_text("mine", &own).unwrap().colors;
        for ground in [c.raised, c.field] {
            assert!(contrast(c.attention_text, ground) >= 4.5, "{own}");
        }
        for under in [c.surface, c.panel] {
            let tint = crate::desktop::components::over(c.attention_soft, under);
            assert!(contrast(c.attention_text, tint) >= 4.5, "{own}");
        }
        let parent = resolve(parent).unwrap().colors;
        assert_ne!(c.attention_text, parent.attention_text, "{own}");
    }
    // Neither a sidebar nor a field far from the pane pulls them along.
    for far in ["panel", "field"] {
        let text = format!(
            r##"{{ "extends": "light", "color": {{ "surface": "#ffffff",
                "attention": "#e5484d", "{far}": "#2c2c2c" }} }}"##
        );
        let c = resolve_text("mine", &text).unwrap().colors;
        assert!(contrast(c.attention_text, c.surface) < 6.0, "{far}");
    }
    // One Dark's error words on a see-through field, as it is seen.
    let own = r##"{ "extends": "one-dark", "color": { "field": "#ffffff10" } }"##;
    let c = resolve_text("mine", own).unwrap().colors;
    let field = crate::desktop::components::over(c.field, c.surface);
    assert!(contrast(c.attention_text, field) >= 4.5);
}

#[test]
fn code_reads_on_changed_words_and_they_still_show_on_their_line() {
    use crate::desktop::{components::over, reads::distance};
    let own = |text: &str| resolve_text("mine", text).unwrap().colors;
    let word = |c: &design::Colors| {
        let line = over(c.added_wash, c.surface);
        (over(c.added_strong, line), line)
    };
    // At Dark's strength this green leaves comments 2.5:1.
    let c = own(r##"{ "color": { "ok": "#a6e3a1" } }"##);
    let (ground, line) = word(&c);
    assert!(contrast(c.text_2, ground) >= 4.5);
    for code in [
        c.muted,
        c.violet,
        c.info,
        c.code,
        c.code_string,
        c.code_number,
    ] {
        assert!(contrast(code, ground) >= 3.0);
    }
    assert!(distance(ground, line) >= 7.0);
    // Code too dim for any ground there does not wipe the mark out.
    let c = own(r##"{ "color": { "ok": "#a6e3a1", "text_2": "#777777" } }"##);
    let (ground, line) = word(&c);
    assert!(distance(ground, line) >= 7.0);
    // One a file chose stays.
    let c = own(r##"{ "color": { "ok": "#a6e3a1", "added_strong": "#a6e3a180" } }"##);
    assert_eq!(design::to_hex(c.added_strong), "#a6e3a180");
}

#[test]
fn see_through_colours_count_as_they_are_seen() {
    use crate::desktop::components::{mix, over};
    let own = |text: &str| resolve_text("mine", text).unwrap().colors;
    let foot = |c: &design::Colors| mix(c.chrome, c.accent, c.chrome_fade);
    let on_pane = |c: &design::Colors, words| contrast(over(words, c.surface), c.surface);

    // A shade laid over Light's pane is no black window.
    let c = own(r##"{ "extends": "light", "color": { "ground": "#00000010" } }"##);
    for ground in [c.chrome, foot(&c)] {
        assert!(contrast(c.text, ground) >= 4.5);
    }
    // The foot takes the accent without its alpha.
    let c = own(r##"{ "extends": "light", "color": { "accent": "#00000080" } }"##);
    assert!(contrast(c.faint, foot(&c)) >= 2.4);
    // The label is the text's colour, then the pane's.
    for text in [
        r##"{ "color": { "text": "#ffffffcc", "accent": "#707070" } }"##,
        r##"{ "color": { "surface": "#18191d20" } }"##,
    ] {
        let c = own(text);
        let label = over(c.on_accent, c.accent);
        assert!(contrast(label, c.accent) >= 4.5, "{text}");
    }
    let c = own(r##"{ "color": { "text": "#ffffffcc" } }"##);
    assert!(on_pane(&c, c.text_2) < on_pane(&c, c.text));
    let c = own(r##"{ "color": { "muted": "#ffffff50" } }"##);
    let muted = over(c.muted, c.surface);
    assert_eq!(design::to_hex(c.faint), design::to_hex(muted));
}

#[test]
fn a_button_on_a_see_through_field_is_washed_as_it_is_seen() {
    use crate::desktop::components::over;
    let own = r##"{ "color": { "field": "#ffffff10" } }"##;
    let c = resolve_text("mine", own).unwrap().colors;
    let wash = gpui::Rgba {
        a: c.wash_strong,
        ..c.text
    };
    let hovered = over(over(wash, c.field), c.surface);
    let washed = over(wash, over(c.field, c.surface));
    assert_eq!(design::to_hex(hovered), design::to_hex(washed));
}

#[test]
fn theme_files_are_bounded_and_pipes_are_refused_without_waiting() {
    let directory = tempfile::tempdir().unwrap();
    let pipe = directory.path().join("pipe.json");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    assert!(read(&pipe).is_err());
    let large = directory.path().join("large.json");
    std::fs::write(&large, " ".repeat(MAX_THEME_BYTES as usize + 1)).unwrap();
    assert!(read(&large).is_err());
}
