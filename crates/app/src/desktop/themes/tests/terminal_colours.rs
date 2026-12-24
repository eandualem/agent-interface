//! Measuring only, not to land: how well everything a program can draw in the
//! terminal reads in each theme, through the theme reader and the grid's own
//! colour code. The test fails with the table as its message.
//!
//! Each number is the contrast of what is seen in a pane with the focus. Text
//! that lets its ground through is laid over it first. The fields of a line are
//! parted by " | ", and the first line of each part names them.

use agent_interface_term::{Attributes, Color, Style, Underline};
use gpui::Rgba;

use super::contrast::APART_LEAST;
use crate::{
    desktop::{
        components::{mix, over},
        design::to_hex,
        reads::{contrast, distance},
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

/// `text` as it is where it has the `least` contrast on `ground`, else moved
/// toward black or white, whichever reads better there, as far as it needs: the
/// rule whose cost `crates/tmux/examples/readable-cost.rs` measures.
fn readable(text: Rgba, ground: Rgba, least: f32) -> Rgba {
    if contrast(text, ground) >= least {
        return text;
    }
    let [black, white] = [0.0, 1.0].map(|part| Rgba {
        r: part,
        g: part,
        b: part,
        a: 1.0,
    });
    let end = if contrast(black, ground) > contrast(white, ground) {
        black
    } else {
        white
    };
    let (mut short, mut enough) = (0.0, 1.0);
    for _ in 0..12 {
        let middle = (short + enough) / 2.0;
        if contrast(mix(text, end, middle), ground) >= least {
            enough = middle;
        } else {
            short = middle;
        }
    }
    mix(text, end, enough)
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

    let listed: Vec<_> = PROGRAMS
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let fields: Vec<_> = line.split('\t').collect();
            let [program, what, text, ground, letters, _] = fields[..] else {
                panic!("not six fields: {line:?}");
            };
            let style = style(colour(text), colour(ground), letters);
            (line, program, what, style)
        })
        .collect();
    let head = "program\twhat\ttext\tground\tattributes\tcells";
    let names = themes.iter().map(|(id, _)| format!("\t{id}"));
    let names = names.collect::<String>();
    line(&format!("f\t{head}{names}"), Vec::new());
    for (fields, _, _, style) in &listed {
        let numbers = themes.iter().map(|(_, theme)| reads(theme, *style));
        line(&format!("f\t{fields}"), numbers.collect());
    }

    // The same with a least contrast, given to the colour as it is seen: 4.5, and
    // for faint text 3.0 beside it.
    let names = themes
        .iter()
        .map(|(id, _)| format!("\t{id} 4.5\t{id} faint 3.0"));
    let names = names.collect::<String>();
    line(&format!("g\t{head}{names}"), Vec::new());
    for (fields, _, _, style) in &listed {
        let faint = style.attributes.contains(Attributes::FAINT);
        let cells = themes.iter().map(|(_, theme)| {
            let (text, ground) = seen::cell(theme, *style);
            let text = over(text, ground);
            let left = |least: f32| {
                let text = readable(text, ground, least);
                format!("{:.2}", contrast(text, ground))
            };
            let faint = if faint { left(3.0) } else { "-".into() };
            format!("\t{}\t{faint}", left(4.5))
        });
        let cells = cells.collect::<String>();
        line(&format!("g\t{fields}{cells}"), Vec::new());
    }

    // What a program tells apart by its colour on one ground, and what of it looks
    // alike: before, with 4.5 for all text, and with 3.0 for what is faint. A
    // blank shows no text. Under it what falls together at 4.5, the pairs that
    // were furthest apart first.
    let alike = "alike before\talike after 4.5\talike after 3.0 for faint";
    let head = format!("h\tprogram\ttheme\tpairs\t{alike}");
    line(&head, Vec::new());
    let head = "h+\tprogram\ttheme\tof a new pair at 4.5\tand\tapart before\tapart after";
    line(head, Vec::new());
    let mut programs = Vec::new();
    for (_, program, ..) in &listed {
        if !programs.contains(program) {
            programs.push(*program);
        }
    }
    for program in programs {
        for (id, theme) in &themes {
            let its = listed
                .iter()
                .filter(|(_, of, what, _)| *of == program && *what != "blank");
            let texts: Vec<_> = its
                .map(|(_, _, what, style)| {
                    let (text, ground) = seen::cell(theme, *style);
                    let text = over(text, ground);
                    let faint = style.attributes.contains(Attributes::FAINT);
                    let least = if faint { 3.0 } else { 4.5 };
                    let moved = [4.5, least].map(|least| readable(text, ground, least));
                    (*what, to_hex(ground), [text, moved[0], moved[1]])
                })
                .collect();
            let (mut pairs, mut alike, mut new) = (0, [0; 3], Vec::new());
            for (at, (one, ground, first)) in texts.iter().enumerate() {
                for (other, under, second) in &texts[at + 1..] {
                    if ground != under || to_hex(first[0]) == to_hex(second[0]) {
                        continue;
                    }
                    pairs += 1;
                    let apart: [f32; 3] = std::array::from_fn(|n| distance(first[n], second[n]));
                    for (count, apart) in alike.iter_mut().zip(apart) {
                        *count += usize::from(apart < APART_LEAST);
                    }
                    if apart[0] >= APART_LEAST && apart[1] < APART_LEAST {
                        new.push((apart, one, other));
                    }
                }
            }
            let [before, after, faint] = alike;
            let counts = format!("{pairs}\t{before}\t{after}\t{faint}");
            line(&format!("h\t{program}\t{id}\t{counts}"), Vec::new());
            if after > before {
                new.sort_by(|a, b| b.0[0].total_cmp(&a.0[0]));
                for (apart, one, other) in new.iter().take(3) {
                    let pair = format!("h+\t{program}\t{id}\t{one}\t{other}");
                    line(&pair, apart[..2].to_vec());
                }
            }
        }
    }
    // What a program wrote can have the mark that parts the fields.
    let table = table.join("\n").replace('|', "¦").replace('\t', " | ");
    panic!("\n{table}\n");
}
