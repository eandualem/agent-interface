//! The colours of a view with a page of its own: one lifted over the panes, as
//! Settings and a menu are, and a quick view. Both are made from the theme's.

use gpui::Rgba;

use super::{Colors, Design, byte_exact};
use crate::desktop::{
    components::{mix, over},
    reads::{contrast, distance, luminance, step_that_reads},
};

/// The contrast words need at rest, and what labels and coloured words need on
/// a row while it is pointed at or chosen (DESIGN.md, "Tokens and themes").
const READS: f32 = 4.5;
const LIT: f32 = 3.5;

const BLACK: Rgba = Rgba {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};
const WHITE: Rgba = Rgba {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 1.0,
};

/// A dark theme's colours for a lifted view: its page a step lighter than
/// the window, with darker wells, lighter rows and white rules laid over it.
/// A light theme's lifted views keep its colours.
pub(in crate::desktop) fn lift(design: &Design) -> Colors {
    let c = &design.colors;
    if design.light {
        return c.clone();
    }
    let page = mix(c.chrome, c.text, 0.03);
    let c = &seen_on(page, design);
    let well = mix(page, BLACK, 0.2);
    let colors = Colors {
        surface: page,
        panel: well,
        field: well,
        hover: mix(page, c.text, 0.045),
        selected: mix(page, c.text, 0.1),
        line: mix(page, WHITE, 0.08),
        line_strong: mix(page, WHITE, 0.12),
        // A step lighter, so muted text keeps 4.5:1 on the lifted ground.
        muted: mix(c.muted, c.text, 0.1),
        ..c.clone()
    };
    read(design, colors, false)
}

/// A theme's colours for a quick view, as the boards draw one. A dark
/// theme's page is a step lighter than the window, with darker wells, rules
/// a step toward its muted text and rows lighter still; a light theme keeps
/// its page, with wells a step toward the window and rules a step toward its
/// strong lines.
pub(in crate::desktop) fn quick_colors(design: &Design) -> Colors {
    let c = &design.colors;
    if design.light {
        let rule = mix(c.surface, c.line_strong, 0.72);
        return Colors {
            panel: mix(c.surface, c.chrome, 0.42),
            line: rule,
            line_strong: rule,
            ..c.clone()
        };
    }
    let page = mix(c.chrome, c.text, 0.01);
    let c = &seen_on(page, design);
    let well = mix(page, BLACK, 0.13);
    // Wells are edged as rules are.
    let rule = mix(page, c.muted, 0.17);
    let colors = Colors {
        surface: page,
        panel: well,
        field: well,
        hover: mix(page, c.text, 0.045),
        selected: mix(page, c.text, 0.1),
        line: rule,
        line_strong: rule,
        // A step lighter, so muted text keeps 4.5:1 on the quick page.
        muted: mix(c.muted, c.text, 0.1),
        ..c.clone()
    };
    read(design, colors, true)
}

/// The theme's colours with its words as they are seen on `ground`: a theme may
/// write them see-through.
fn seen_on(ground: Rgba, design: &Design) -> Colors {
    let mut c = design.colors.clone();
    if design.own_colors {
        for words in [
            &mut c.text,
            &mut c.text_2,
            &mut c.muted,
            &mut c.accent_text,
            &mut c.attention_text,
            &mut c.ok,
            &mut c.info,
            &mut c.code,
        ] {
            *words = over(*words, ground);
        }
    }
    c
}

/// `page` with the theme's words made to read on it, as `themes/made.rs` does
/// on the pane: the page is another ground, and mostly takes contrast from
/// them. A word that reads there stays. Dark's and Light's own all do.
fn read(design: &Design, mut page: Colors, quick: bool) -> Colors {
    if !design.own_colors {
        return page;
    }
    // A theme may be light and not say so.
    let end = if luminance(page.surface) > luminance(page.text) {
        BLACK
    } else {
        WHITE
    };
    let (surface, hover) = (page.surface, page.hover);
    let wells = [page.panel, page.field];
    let rows = [hover, page.selected, page.panel, page.field];
    let on = |least: f32, grounds: &[Rgba]| -> Vec<(Rgba, f32)> {
        grounds.iter().map(|ground| (*ground, least)).collect()
    };

    let names = [on(READS, &[surface]), on(READS, &rows)].concat();
    let text = step_that_reads(page.text, end, &names);
    page.text_2 = step_that_reads(page.text_2, text, &names);
    let pane = Rgba {
        a: 1.0,
        ..design.colors.surface
    };
    page.text = apart_as_on_the_pane(text, end, &page, &seen_on(pane, design));
    let labels = [on(READS, &[surface]), on(LIT, &rows)].concat();
    page.muted = step_that_reads(page.muted, page.text, &labels);

    let tints = |tint: Rgba| [surface, page.panel].map(|ground| over(tint, ground));
    let mut accent = [on(READS, &[surface]), on(READS, &tints(page.accent_soft))].concat();
    let mut attention = [on(READS, &[surface]), on(READS, &wells)].concat();
    let mut ok = on(READS, &[surface]);
    if quick {
        // Tags, errors and "ready" stand in its lists and wells too.
        accent.extend(on(LIT, &[over(page.accent_soft, hover)]));
        attention.extend(on(READS, &tints(page.attention_soft)));
        attention.extend(on(LIT, &[hover, over(page.attention_soft, hover)]));
        ok.extend(on(READS, &wells));
        ok.extend(on(LIT, &[hover, page.selected]));
    }
    let inline = mix(surface, page.text, 0.05);
    page.accent_text = step_that_reads(page.accent_text, end, &accent);
    page.attention_text = step_that_reads(page.attention_text, end, &attention);
    page.ok = step_that_reads(page.ok, end, &ok);
    page.info = step_that_reads(page.info, end, &on(READS, &[surface]));
    page.code = step_that_reads(page.code, end, &on(READS, &[page.panel, inline]));
    page
}

/// `text` further toward `end`, until it is as far from the page's `text_2` as
/// the two are on the `pane`, but with no more contrast than it has there.
fn apart_as_on_the_pane(text: Rgba, end: Rgba, page: &Colors, pane: &Colors) -> Rgba {
    let apart = distance(pane.text, pane.text_2);
    let most = contrast(pane.text, pane.surface);
    let mut last = text;
    for percent in 0..=100u8 {
        let step = byte_exact(mix(text, end, f32::from(percent) / 100.0));
        if contrast(step, page.surface) > most {
            break;
        }
        last = step;
        if distance(step, page.text_2) >= apart {
            break;
        }
    }
    last
}

#[cfg(test)]
mod tests;
