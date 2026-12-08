//! Reads the captures recorded from each tmux version in `tests/captures`
//! (recorded by `examples/record-captures.rs`).

use std::path::{Path, PathBuf};

use agent_interface_tmux::capture::{self, Attributes, Color, Link, Row, Style, Underline};

/// Every recorded version's directory and its version string.
fn versions() -> Vec<(String, PathBuf)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/captures");
    let mut versions: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                path,
            )
        })
        .collect();
    versions.sort();
    assert!(versions.len() >= 2, "captures from at least 3.3 and 3.8");
    versions
}

fn read(directory: &Path, name: &str) -> Vec<u8> {
    std::fs::read(directory.join(format!("{name}.txt"))).unwrap()
}

/// The recorded reply lines: one per row of the 20x5 fixture pane, each
/// ended by a line feed in the file.
fn rows(directory: &Path, name: &str) -> Vec<Row> {
    let capture = read(directory, name);
    let lines = capture.strip_suffix(b"\n").unwrap_or(&capture);
    let rows = capture::rows(lines.split(|&byte| byte == b'\n')).unwrap();
    assert_eq!(rows.len(), 5, "{}/{name}", directory.display());
    rows
}

/// A row's cells as (character, style, link, line drawing), with blank
/// default cells at the end left out: later versions capture them.
fn cells(row: &Row) -> Vec<(char, Style, Option<Link>, bool)> {
    let mut cells: Vec<_> = row
        .segments
        .iter()
        .flat_map(|segment| {
            segment
                .text
                .chars()
                .map(|c| (c, segment.style, segment.link.clone(), segment.line_drawing))
        })
        .collect();
    while cells.last().is_some_and(|(c, style, link, _)| {
        *c == ' ' && *style == Style::default() && link.is_none()
    }) {
        cells.pop();
    }
    cells
}

fn style(attributes: &[Attributes]) -> Style {
    let mut style = Style::default();
    for &attribute in attributes {
        style.attributes.insert(attribute);
    }
    style
}

#[test]
fn reads_every_attribute_underline_and_colour() {
    let underline = |kind, color| Style {
        underline: kind,
        underline_color: color,
        ..Style::default()
    };
    let expected = [
        ('B', style(&[Attributes::BOLD])),
        ('D', style(&[Attributes::FAINT])),
        ('I', style(&[Attributes::ITALIC])),
        ('U', underline(Underline::Single, Color::Default)),
        ('W', underline(Underline::Double, Color::Default)),
        ('C', underline(Underline::Curly, Color::Default)),
        ('T', underline(Underline::Dotted, Color::Default)),
        ('H', underline(Underline::Dashed, Color::Default)),
        ('K', style(&[Attributes::BLINK])),
        ('V', style(&[Attributes::INVERSE])),
        ('X', style(&[Attributes::INVISIBLE])),
        ('S', style(&[Attributes::STRIKETHROUGH])),
        // tmux writes the overline as 5:3, which is not blink.
        ('O', style(&[Attributes::OVERLINE])),
        ('L', underline(Underline::Single, Color::Palette(196))),
        ('R', underline(Underline::Single, Color::Rgb(1, 2, 3))),
    ];
    let fg = |color| Style {
        foreground: color,
        ..Style::default()
    };
    let bg = |color| Style {
        background: color,
        ..Style::default()
    };
    let colours = [
        ('a', fg(Color::Palette(1))),
        ('b', fg(Color::Palette(9))),
        ('c', fg(Color::Palette(123))),
        ('d', fg(Color::Rgb(10, 20, 30))),
        ('e', bg(Color::Palette(4))),
        ('f', bg(Color::Palette(12))),
        ('g', bg(Color::Palette(200))),
        ('h', bg(Color::Rgb(4, 5, 6))),
    ];
    for (version, directory) in versions() {
        let rows = rows(&directory, "styles");
        for (row, expected) in [(0, &expected[..]), (1, &colours[..])] {
            let got: Vec<_> = cells(&rows[row])
                .into_iter()
                .map(|(c, s, ..)| (c, s))
                .collect();
            assert_eq!(got, expected, "tmux {version}, row {row}");
        }
    }
}

#[test]
fn rejects_what_tmux_does_not_capture() {
    for line in [
        &b"a\\x"[..],
        b"a\\01",
        b"\\033[2J",
        b"\\033]0;title\\033\\\\",
        b"\\033(0",
        b"\\033[1",
        b"bell\\007",
    ] {
        assert!(
            capture::rows([line]).is_err(),
            "{}",
            String::from_utf8_lossy(line)
        );
    }
}
