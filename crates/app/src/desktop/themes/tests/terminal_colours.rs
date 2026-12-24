//! Measuring only, not to land: how well everything a program can draw in the
//! terminal reads in each theme, through the theme reader and the grid's own
//! colour code. The test fails with the table as its message.
//!
//! Each number is the contrast of what is seen in a pane with the focus. Text
//! that lets its ground through is laid over it first. One line of the table is
//! one line of tabs, and the first of each part names its columns.

use agent_interface_term::{Attributes, Color, Style, Underline};

use crate::{
    desktop::{
        components::over,
        reads::contrast,
        themes::{BUNDLED, resolve},
    },
    view::{Appearance, seen},
};

/// What programs were seen to draw: the program, what, its text's colour and its
/// ground's (d, 0 to 255 or #rrggbb), its attributes (b, f, i, r, u) and in how
/// many cells.
const PROGRAMS: &str = include_str!("terminal_programs.tsv");

/// Theme `id` as `desktop/terminal.rs` hands it to the grid.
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

fn colour(text: &str) -> Color {
    if text == "d" {
        return Color::Default;
    }
    let Some(hex) = text.strip_prefix('#') else {
        return Color::Palette(text.parse().expect(text));
    };
    let part = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).expect(text);
    Color::Rgb(part(0), part(2), part(4))
}

fn style(foreground: Color, background: Color, letters: &str) -> Style {
    let mut style = Style {
        foreground,
        background,
        ..Style::default()
    };
    for letter in letters.chars() {
        match letter {
            'b' => style.attributes.insert(Attributes::BOLD),
            'f' => style.attributes.insert(Attributes::FAINT),
            'i' => style.attributes.insert(Attributes::ITALIC),
            'r' => style.attributes.insert(Attributes::INVERSE),
            'u' => style.underline = Underline::Single,
            '-' => {}
            other => panic!("no attribute {other:?} in {letters:?}"),
        }
    }
    style
}

/// The contrast of a cell's text with its ground, as they are seen.
fn reads(theme: &Appearance, style: Style) -> f32 {
    let (text, ground) = seen::cell(theme, style);
    contrast(over(text, ground), ground)
}

#[test]
fn table_of_the_terminals_colours() {
    let ids = ["dark", "light"].into_iter();
    let ids = ids.chain(BUNDLED.iter().map(|(id, _)| *id));
    let themes: Vec<_> = ids.map(|id| (id, appearance(id))).collect();
    let mut table = Vec::new();
    let mut line = |first: &str, numbers: Vec<f32>| {
        let numbers = numbers.iter().map(|number| format!("\t{number:.2}"));
        table.push(format!("{first}{}", numbers.collect::<String>()));
    };
    let palette = || (0..16u8).map(Color::Palette);
    let names = (0..16).map(|n| format!("\t{n}")).collect::<String>();
    let plain = Color::Default;

    line(
        "a\ttheme\tdefault text\tfaint\tinverse\tfaint and inverse",
        Vec::new(),
    );
    for (id, theme) in &themes {
        let kinds = ["-", "f", "r", "fr"].map(|kind| reads(theme, style(plain, plain, kind)));
        line(&format!("a\t{id}"), kinds.to_vec());
    }

    let head = format!("b\ttheme\tas text on the page{names}");
    line(&head, Vec::new());
    for (id, theme) in &themes {
        for (kind, letters) in [("plain", "-"), ("faint", "f")] {
            let texts = palette().map(|text| reads(theme, style(text, plain, letters)));
            line(&format!("b\t{id}\t{kind}"), texts.collect());
        }
    }

    let head = format!("c\ttheme\tas ground, under{names}");
    line(&head, Vec::new());
    for (id, theme) in &themes {
        for (name, text) in [
            ("default text", plain),
            ("0", Color::Palette(0)),
            ("7", Color::Palette(7)),
            ("15", Color::Palette(15)),
        ] {
            let grounds = palette().map(|ground| reads(theme, style(text, ground, "-")));
            line(&format!("c\t{id}\t{name}"), grounds.collect());
        }
        let grounds = palette().map(|ground| {
            let (_, ground) = seen::cell(theme, style(plain, ground, "-"));
            contrast(ground, theme.background)
        });
        line(&format!("c\t{id}\tagainst the page"), grounds.collect());
    }

    // A selected cell and the one under the cursor take these colours whatever
    // the program set (`build_bg_runs`, `build_text_runs`).
    line(
        "d\ttheme\tselected text on the selection\tselection against the page\tcursor against the page, as the page's colour on it\tline under default text",
        Vec::new(),
    );
    for (id, theme) in &themes {
        let underlined = style(plain, plain, "u");
        let under = seen::underline(theme, underlined).expect("a line");
        for text in palette().chain([plain]) {
            let style = style(text, plain, "u");
            let (text, _) = seen::cell(theme, style);
            assert_eq!(seen::underline(theme, style), Some(text), "{id}");
        }
        let numbers = [
            contrast(theme.selection_text, theme.selection),
            contrast(theme.selection, theme.background),
            contrast(theme.cursor, theme.background),
            contrast(over(under, theme.background), theme.background),
        ];
        line(&format!("d\t{id}"), numbers.to_vec());
    }
    line(
        "d\tevery line under text has the text's own colour, whatever colour the program asks for; a link is drawn as any other text",
        Vec::new(),
    );

    line(
        "e\ttheme\tof the 240 colours from 16 as text: under 4.5\tunder 3",
        Vec::new(),
    );
    for (id, theme) in &themes {
        let under = |least: f32| {
            let texts = (16..=255u8).map(|text| style(Color::Palette(text), plain, "-"));
            texts.filter(|text| reads(theme, *text) < least).count()
        };
        let counts = format!("e\t{id}\t{}\t{}", under(4.5), under(3.0));
        line(&counts, Vec::new());
    }

    let names = themes.iter().map(|(id, _)| format!("\t{id}"));
    let head = "f\tprogram\twhat\ttext\tground\tattributes\tcells";
    line(&format!("{head}{}", names.collect::<String>()), Vec::new());
    for listed in PROGRAMS.lines().filter(|line| !line.trim().is_empty()) {
        let fields: Vec<_> = listed.split('\t').collect();
        let [_, _, text, ground, letters, _] = fields[..] else {
            panic!("not six fields: {listed:?}");
        };
        let style = style(colour(text), colour(ground), letters);
        let numbers = themes.iter().map(|(_, theme)| reads(theme, style));
        line(&format!("f\t{listed}"), numbers.collect());
    }
    panic!("\n{}\n", table.join("\n"));
}
