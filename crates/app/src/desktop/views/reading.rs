//! The look of reading elements, wherever they are drawn. Native Markdown
//! draws tables, code, quotes and rules from it, and the stylesheet given to
//! HTML documents is built from it, so the same element looks the same in a
//! skill, an answer and a document.

use agent_interface_code_text::colour::Class;
use gpui::Rgba;

use crate::desktop::{
    components as ui,
    design::{Colors, colors},
};

/// The colours of each reading element in the theme in use.
pub(super) struct Reading {
    /// A quiet fill behind a table header or inline code.
    pub tint: Rgba,
    pub table_head: Rgba,
    pub table_line: Rgba,
    pub code_text: Rgba,
    pub code_fill: Rgba,
    /// A block of code: its fill and its border.
    pub block_fill: Rgba,
    pub block_line: Rgba,
    pub quote_bar: Rgba,
    pub quote_text: Rgba,
    pub rule: Rgba,
    pub link: Rgba,
    /// Behind selected text, which keeps its own colour.
    pub selection: Rgba,
}

/// How far a block of code sits below the page: the step from page to
/// window ground in the dark theme, where that ground reads as a well.
const WELL_STEP: f32 = 0.035;

/// The page moved toward the window's ground by at most [`WELL_STEP`] of
/// lightness: a quiet well in every theme, where a light theme's grey
/// ground would make a slab.
pub(in crate::desktop) fn well(page: Rgba, ground: Rgba) -> Rgba {
    let lightness = |c: Rgba| (c.r + c.g + c.b) / 3.;
    let step = (lightness(page) - lightness(ground)).abs();
    // No step at all divides to infinity, which `min` keeps at the ground.
    ui::mix(page, ground, (WELL_STEP / step).min(1.))
}

pub(super) fn look() -> Reading {
    let c = colors();
    // The page with a little of its text colour: visible in every theme
    // without the weight of a selected row.
    let tint = ui::mix(c.surface, c.text, 0.05);
    Reading {
        tint,
        table_head: tint,
        table_line: ui::rule(),
        code_text: c.code,
        code_fill: tint,
        block_fill: well(c.surface, c.ground),
        block_line: ui::rule(),
        quote_bar: ui::rule_strong(),
        quote_text: c.muted,
        rule: ui::rule(),
        link: c.accent_text,
        selection: Rgba {
            a: 0.35,
            ..c.accent
        },
    }
}

/// The colour of a piece of code, wherever code is shown.
pub(super) fn colour(class: Option<Class>) -> Rgba {
    colour_in(colors(), class)
}

/// [`colour`] for many pieces: `colors` looks the theme up each time.
pub(super) fn colour_in(c: &Colors, class: Option<Class>) -> Rgba {
    match class {
        None | Some(Class::Strong | Class::Emphasis | Class::StrongEmphasis) => c.text_2,
        Some(Class::Keyword | Class::Heading) => c.violet,
        Some(Class::Type | Class::Link) => c.info,
        Some(Class::Function | Class::Literal) => c.code,
        Some(Class::Comment | Class::Punctuation) => c.muted,
        Some(Class::String) => c.code_string,
        Some(Class::Number) => c.code_number,
    }
}

/// A diff's added and removed lines: each one's fill, and a colour for its
/// sign that reads on that fill at 4.5:1, darkened or lightened if needed.
fn diff_colours(c: &crate::desktop::design::Colors) -> [(Rgba, Rgba); 2] {
    use crate::desktop::{design::byte_exact, reads::contrast};
    let readable = |ink: Rgba, fill: Rgba| {
        // Black or white, whichever reads better, reads at 4.5:1 or more on
        // any fill.
        let [black, white] = [0., 1.].map(|v| Rgba {
            r: v,
            g: v,
            b: v,
            a: 1.,
        });
        let far = if contrast(black, fill) > contrast(white, fill) {
            black
        } else {
            white
        };
        (0..=10)
            .map(|step| byte_exact(ui::mix(ink, far, step as f32 / 10.)))
            .find(|ink| contrast(*ink, fill) >= 4.5)
            .unwrap_or(far)
    };
    // Checked as the page gets them: in whole bytes, as `hex` writes them.
    let add = byte_exact(ui::mix(c.surface, c.ok, 0.16));
    let remove = byte_exact(ui::mix(c.surface, c.attention, 0.16));
    [
        (add, readable(c.ok, add)),
        (remove, readable(c.attention_text, remove)),
    ]
}

/// `color` as CSS.
fn hex(color: Rgba) -> String {
    let part = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
    let (r, g, b) = (part(color.r), part(color.g), part(color.b));
    if color.a < 1. {
        format!("rgba({r}, {g}, {b}, {:.3})", color.a.max(0.))
    } else {
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

/// The colours a document's page has in the theme in use, written out: light or
/// dark and the few that make its look. They tell a picture of the page in this
/// theme from one in another, also in a person's own theme changed under its
/// name. The same whether a pane or a quick view shows the page.
pub(super) fn page_colours() -> String {
    let design = crate::desktop::design::tokens();
    let c = &design.colors;
    let mut colours = String::from(if design.light { "light" } else { "dark" });
    for color in [c.surface, c.text, c.muted, c.accent, c.field, c.line] {
        colours.push(' ');
        colours.push_str(&hex(color));
    }
    colours
}

/// The script that draws an HTML document in the theme in use: its colours
/// mapped onto the theme, then the reading elements styled as above.
pub(super) fn document_script() -> std::rc::Rc<str> {
    use std::{cell::RefCell, rc::Rc};
    thread_local! {
        /// The script of the last theme asked for; themes live for the process.
        static LAST: RefCell<Option<(usize, Rc<str>)>> = const { RefCell::new(None) };
    }
    let design = crate::desktop::design::tokens();
    let key = std::ptr::from_ref(design) as usize;
    LAST.with_borrow_mut(|last| {
        if let Some((known, script)) = last
            && *known == key
        {
            return script.clone();
        }
        let script: Rc<str> = script(&design.colors, crate::desktop::design::is_light()).into();
        *last = Some((key, script.clone()));
        script
    })
}

fn script(c: &crate::desktop::design::Colors, light: bool) -> String {
    let look = look();
    let t = crate::desktop::design::tokens();
    let [(add, add_sign), (remove, remove_sign)] = diff_colours(c);
    let palette = serde_json::json!({
        "scheme": if light { "light" } else { "dark" },
        // What a document may use as `var(--ai-…)`.
        "variables": {
            "background": hex(c.surface),
            "field": hex(c.field),
            "surface": hex(look.tint),
            "text": hex(c.text),
            "muted": hex(c.muted),
            "accent": hex(look.link),
            "line": hex(look.table_line),
            "line-strong": hex(look.quote_bar),
            "attention": hex(c.attention_text),
            "ok": hex(c.ok),
            "info": hex(c.info),
            "violet": hex(c.violet),
            "code": hex(look.code_text),
            "code-fill": hex(look.code_fill),
            "block": hex(look.block_fill),
            "table-head": hex(look.table_head),
            "selection": hex(look.selection),
            // A diff's added and removed lines: their fill and their sign.
            "diff-add": hex(add),
            "diff-add-sign": hex(add_sign),
            "diff-remove": hex(remove),
            "diff-remove-sign": hex(remove_sign),
            // The views' column, which the bar over the page stands in. The
            // page is zoomed so that a CSS pixel is an interface pixel.
            "column": format!("{}px", ui::column_inner()),
            "column-margin": format!("{}px", t.space.s24),
        },
        // Neutrals, from the page to its text.
        "ramp": {
            "page": hex(c.surface),
            // A card lighter than a light page, or darker than a dark one.
            "raised": hex(if light { c.field } else { c.ground }),
            "tint": hex(look.tint),
            "lineStrong": hex(c.line_strong),
            "faint": hex(c.faint),
            "muted": hex(c.muted),
            "text2": hex(c.text_2),
            "text": hex(c.text),
        },
        // A chromatic colour takes the nearest of these in hue.
        "hues": [
            hex(c.accent_text), hex(c.attention_text), hex(c.ok),
            hex(c.info), hex(c.violet), hex(c.green),
        ],
        "css": include_str!("../../../assets/document/theme.css"),
        "scrollbar": include_str!("../../../assets/document/scrollbar.css"),
    });
    include_str!("../../../assets/document/theme.js").replacen(
        "/*PALETTE*/ {}",
        &palette.to_string(),
        1,
    )
}
