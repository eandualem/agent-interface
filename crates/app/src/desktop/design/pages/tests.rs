use super::*;
use crate::desktop::{
    design::{builtin, to_hex},
    themes::{resolve, resolve_text},
};

#[test]
fn a_lifted_view_in_the_dark_theme_takes_the_designed_lifted_page() {
    let dark = builtin(false);
    let lifted = lift(dark);
    // The design's #2f3035, to within a step of one channel.
    let designed = Rgba {
        r: 47.0 / 255.0,
        g: 48.0 / 255.0,
        b: 53.0 / 255.0,
        a: 1.0,
    };
    let near = |one: f32, two: f32| (one - two).abs() <= 1.5 / 255.0;
    let s = lifted.surface;
    assert!(
        near(s.r, designed.r) && near(s.g, designed.g) && near(s.b, designed.b),
        "{}",
        to_hex(s)
    );
    // Its wells sit below its page, as fields and cards in it.
    assert!(lifted.field.r < lifted.surface.r);
    assert_eq!(lift(builtin(true)), builtin(true).colors);
}

#[test]
fn a_quick_view_in_the_dark_theme_takes_the_boards_page() {
    let quick = quick_colors(builtin(false));
    assert_eq!(to_hex(quick.surface), "#2b2c30");
    assert_eq!(to_hex(quick.panel), "#25262a");
    // A light theme keeps its page, with its wells below it.
    let light = quick_colors(builtin(true));
    assert_eq!(light.surface, builtin(true).colors.surface);
    assert!(light.panel.r < light.surface.r);
}

#[test]
fn dark_and_light_keep_every_word_on_both_pages() {
    for id in ["dark", "light"] {
        let design = resolve(id).unwrap();
        let c = &design.colors;
        let muted = if design.light {
            c.muted
        } else {
            mix(c.muted, c.text, 0.1)
        };
        for page in [lift(&design), quick_colors(&design)] {
            let words = |c: &Colors| {
                let coloured = [c.accent_text, c.attention_text, c.ok, c.info, c.code];
                (c.text, c.text_2, coloured)
            };
            assert_eq!(words(&page), words(c), "{id}");
            assert_eq!(page.muted, muted, "{id}");
        }
    }
}

#[test]
fn text_stays_as_far_from_text_2_as_on_the_pane() {
    // This text_2 has to go on to where the text was.
    let own = r##"{ "extends": "one-dark", "color": { "text": "#abb2bf", "text_2": "#a2a8b3" } }"##;
    let design = resolve_text("mine", own).unwrap();
    let c = &design.colors;
    for page in [lift(&design), quick_colors(&design)] {
        assert_ne!(page.text_2, c.text_2);
        assert!(distance(page.text, page.text_2) >= distance(c.text, c.text_2));
        assert!(contrast(page.text, page.surface) <= contrast(c.text, c.surface));
    }
}

#[test]
fn a_light_theme_that_does_not_say_so_gets_darker_words() {
    let own = r##"{ "color": { "surface": "#ffffff", "text": "#333333" } }"##;
    let design = resolve_text("mine", own).unwrap();
    assert!(!design.light);
    for c in [lift(&design), quick_colors(&design)] {
        let names = [c.text, c.text_2, c.muted];
        let coloured = [c.accent_text, c.attention_text, c.ok, c.info];
        for words in names.into_iter().chain(coloured) {
            assert!(contrast(words, c.surface) >= 4.5, "{}", to_hex(words));
        }
    }
}

#[test]
fn see_through_words_come_out_of_both_pages_as_they_are_seen() {
    let words = |own: &str| {
        let text = format!(r##"{{ "color": {{ {own} }} }}"##);
        let design = resolve_text("mine", &text).unwrap();
        [lift(&design), quick_colors(&design)].map(|page| (design.colors.clone(), page))
    };
    // It reads as it is, so it is no brighter than the theme asked for.
    for (own, page) in words(r##""text": "#ffffffcc""##) {
        assert_eq!(to_hex(page.text), to_hex(over(own.text, page.surface)));
    }
    // Lifted until it reads there, and still quieter than the text.
    for (_, page) in words(r##""muted": "#ffffff50""##) {
        let muted = contrast(page.muted, page.surface);
        assert!(muted >= 4.5 && muted < contrast(page.text, page.surface));
    }
}
