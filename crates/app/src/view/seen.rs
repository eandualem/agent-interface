//! Measuring only, not to land: the colours in which the grid draws a cell, for
//! the table of `desktop/themes/tests/terminal_colours.rs`.

use super::*;

/// The text and the ground of a cell of `style`, as its row is painted. The
/// text can let some of its ground through.
pub(crate) fn cell(appearance: &Appearance, style: Style) -> (Rgba, Rgba) {
    let font = gpui::font("Menlo");
    let paint = painter(appearance, &font);
    let ground = paint.background(style);
    assert_eq!(paint.colors(style).1, ground);
    let ground = ground.map_or(appearance.background, Rgba::from);
    (paint.text_run(style).color.into(), ground)
}

/// The colour of the line under a cell of `style`, if it has one.
pub(crate) fn underline(appearance: &Appearance, style: Style) -> Option<Rgba> {
    let font = gpui::font("Menlo");
    let line = painter(appearance, &font).text_run(style).underline?;
    line.color.map(Rgba::from)
}

fn painter<'a>(appearance: &'a Appearance, font: &'a Font) -> PaintStyle<'a> {
    PaintStyle {
        appearance,
        cell: Size::default(),
        batch_ascii: true,
        font,
    }
}
