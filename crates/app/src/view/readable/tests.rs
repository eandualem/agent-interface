//! What the grid draws a cell's text in, through [`PaintStyle::text_run`].

use agent_interface_term::{Attributes, Color, Style, Underline};
use gpui::{Hsla, Rgba, Size};

use super::{DIM, TEXT};
use crate::{
    desktop::{
        reads::contrast,
        themes::{BUNDLED, resolve},
    },
    view::{Appearance, PaintStyle},
};

/// What a program can ask for that changes how its text reads.
const KINDS: [&[Attributes]; 4] = [
    &[],
    &[Attributes::FAINT],
    &[Attributes::INVERSE],
    &[Attributes::INVERSE, Attributes::FAINT],
];

/// Theme `id` as the desktop hands it to the grid.
fn appearance(id: &str) -> Appearance {
    let terminal = resolve(id).expect(id).terminal;
    Appearance {
        font_family: "Menlo".into(),
        font_size: 13.0,
        foreground: terminal.text,
        background: terminal.background,
        cursor: terminal.cursor,
        selection: terminal.selection,
        selection_text: terminal.selection_text,
        palette: terminal.palette,
    }
}

fn themes() -> impl Iterator<Item = (&'static str, Appearance)> {
    let ids = ["dark", "light"].into_iter();
    ids.chain(BUNDLED.iter().map(|(id, _)| *id))
        .map(|id| (id, appearance(id)))
}

/// A cell with a line under and through its text, and with `attributes`.
fn style(foreground: Color, background: Color, attributes: &[Attributes]) -> Style {
    let mut style = Style {
        foreground,
        background,
        underline: Underline::Single,
        attributes: Attributes::STRIKETHROUGH,
    };
    for attribute in attributes {
        style.attributes.insert(*attribute);
    }
    style
}

fn rgb(hex: u32) -> Color {
    let [_, r, g, b] = hex.to_be_bytes();
    Color::Rgb(r, g, b)
}

/// The colour in which the grid draws `text`, and what a program chose: its
/// colour, at half strength where it is dim, and the ground it is on.
fn drawn(theme: &Appearance, style: Style, text: &str) -> (Hsla, Rgba, Rgba) {
    let font = gpui::font("Menlo");
    let paint = PaintStyle {
        appearance: theme,
        cell: Size::default(),
        batch_ascii: true,
        font: &font,
    };
    let run = paint.text_run(style, text, false, false);
    let lines = [
        run.underline.and_then(|line| line.color),
        run.strikethrough.and_then(|line| line.color),
    ];
    assert_eq!(lines, [Some(run.color); 2], "the lines of {style:?}");
    let colour = |colour, default| paint.color(colour).unwrap_or(default);
    let mut chosen = colour(style.foreground, theme.foreground);
    let mut ground = colour(style.background, theme.background);
    if style.attributes.contains(Attributes::INVERSE) {
        std::mem::swap(&mut chosen, &mut ground);
    }
    if style.attributes.contains(Attributes::FAINT) {
        chosen.a *= 0.5;
    }
    (run.color, chosen, ground)
}

/// The contrast of `text` with `ground`, as the screen has them: in bytes.
fn reads(text: Rgba, ground: Rgba) -> f32 {
    let seen = |text_part: f32, ground: f32| {
        ((ground + (text_part - ground) * text.a) * 255.0).round() / 255.0
    };
    let seen = Rgba {
        r: seen(text.r, ground.r),
        g: seen(text.g, ground.g),
        b: seen(text.b, ground.b),
        a: 1.0,
    };
    contrast(seen, ground)
}

/// Why a cell of `style` is not drawn as it has to be: exactly in the colour
/// the program chose where that reads, else moved just as far as it needs.
fn fault(theme: &Appearance, style: Style) -> Option<String> {
    let dim = style.attributes.contains(Attributes::FAINT);
    let least = if dim { DIM } else { TEXT };
    let (text, chosen, ground) = drawn(theme, style, "a");
    let (before, now) = (reads(chosen, ground), reads(text.into(), ground));
    let right = if before >= least {
        text == Hsla::from(chosen)
    } else {
        // One step more or less is up to two hundredths of the contrast.
        (least - 0.001..least * 1.03).contains(&now)
    };
    (!right).then(|| format!("{style:?}: {before:.3}, drawn with {now:.3}"))
}

#[test]
fn every_colour_reads_on_the_page_of_every_theme_and_is_exact_where_it_did() {
    let mut faults = Vec::new();
    for (id, theme) in themes() {
        let colours = (0..=255).map(Color::Palette).chain([Color::Default]);
        for colour in colours {
            for attributes in &KINDS[..2] {
                let fault = fault(&theme, style(colour, Color::Default, attributes));
                faults.extend(fault.map(|fault| format!("{id} {fault}")));
            }
        }
    }
    let first = faults.iter().take(20).cloned().collect::<Vec<_>>();
    assert!(faults.is_empty(), "{}:\n{}", faults.len(), first.join("\n"));
}

#[test]
fn text_is_measured_against_the_ground_a_program_gave_it() {
    let theme = appearance("dark");
    let grounds = [0x00_0000, 0x3a_3a3a, 0x77_7777, 0xd7_ffd7, 0xff_ffff];
    let texts = [0x00_0000, 0x1c_1c1c, 0x80_8080, 0xff_5f5f, 0xff_ffff];
    let mut faults = Vec::new();
    for ground in grounds {
        for text in texts {
            for attributes in KINDS {
                faults.extend(fault(&theme, style(rgb(text), rgb(ground), attributes)));
            }
        }
    }
    // The theme's own two colours, the other way round.
    let plain = style(Color::Default, Color::Default, &[Attributes::INVERSE]);
    faults.extend(fault(&theme, plain));
    assert!(faults.is_empty(), "\n{}", faults.join("\n"));
}

#[test]
fn drawings_and_hidden_text_keep_the_colour_a_program_chose() {
    let theme = appearance("dark");
    // Nearly the page's own colour, as a frame or a shade may well be.
    let faded = style(rgb(0x2a_2b30), Color::Default, &[]);
    for text in [
        "\u{2500}",
        "\u{2588}",
        "\u{2591}",
        "\u{259f}",
        "\u{e0a0}",
        "\u{e0b0}",
        "\u{e0d7}",
        "\u{1fb00}",
        "\u{1fbff}",
    ] {
        let (now, chosen, _) = drawn(&theme, faded, text);
        assert_eq!(
            now,
            Hsla::from(chosen),
            "U+{:04X}",
            text.chars().next().unwrap() as u32
        );
    }
    // Words, and the signs beside those: a spinner is made of Braille.
    for text in [
        "a", "\u{24ff}", "\u{25a0}", "\u{25cf}", "\u{280b}", "\u{4e00}",
    ] {
        let (now, _, ground) = drawn(&theme, faded, text);
        assert!(reads(now.into(), ground) >= TEXT - 0.001, "{text}");
    }
    let hidden = style(rgb(0x2a_2b30), Color::Default, &[Attributes::INVISIBLE]);
    assert_eq!(drawn(&theme, hidden, "a").0.a, 0.0);
}

#[test]
fn selected_text_and_the_text_under_the_cursor_keep_the_themes_colours() {
    let font = gpui::font("Menlo");
    for (id, theme) in themes() {
        let paint = PaintStyle {
            appearance: &theme,
            cell: Size::default(),
            batch_ascii: true,
            font: &font,
        };
        let faint = style(Color::Palette(8), Color::Default, &[Attributes::FAINT]);
        let selected = paint.text_run(faint, "a", true, true).color;
        assert_eq!(selected, Hsla::from(theme.selection_text), "{id}, selected");
        let cursor = paint.text_run(faint, "a", false, true).color;
        assert_eq!(cursor, Hsla::from(theme.background), "{id}, the cursor");
    }
}
