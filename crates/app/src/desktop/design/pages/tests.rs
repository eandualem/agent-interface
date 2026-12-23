use super::*;
use crate::desktop::design::{builtin, to_hex};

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
