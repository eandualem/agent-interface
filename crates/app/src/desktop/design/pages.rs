//! The colours of a view with a page of its own: one lifted over the panes, as
//! Settings and a menu are, and a quick view. Both are made from the theme's.

use gpui::Rgba;

use super::{Colors, Design};
use crate::desktop::components::mix;

const BLACK: Rgba = Rgba {
    r: 0.0,
    g: 0.0,
    b: 0.0,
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
    let white = Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    let page = mix(c.chrome, c.text, 0.03);
    let well = mix(page, BLACK, 0.2);
    Colors {
        surface: page,
        panel: well,
        field: well,
        hover: mix(page, c.text, 0.045),
        selected: mix(page, c.text, 0.1),
        line: mix(page, white, 0.08),
        line_strong: mix(page, white, 0.12),
        // A step lighter, so muted text keeps 4.5:1 on the lifted ground.
        muted: mix(c.muted, c.text, 0.1),
        ..c.clone()
    }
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
    let well = mix(page, BLACK, 0.13);
    // Wells are edged as rules are.
    let rule = mix(page, c.muted, 0.17);
    Colors {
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
    }
}

#[cfg(test)]
mod tests;
