//! Where the text of a line stands, estimated.
//!
//! A line of a hundred thousand characters is drawn piece by piece, so its
//! other pieces need a place before they are ever shaped. That place is
//! counted here in columns of the monospace font: one or two for a character
//! as Unicode suggests, and tabs to every fourth. It is an estimate: the font
//! that draws a wide character need not give it two columns. Where a click
//! lands or a cursor stands is known only from the shaped text.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::text::Text;

/// Columns from one tab stop to the next.
pub const TAB: usize = 4;

/// The bytes after which a line is cut, at the next whole character. Two or
/// three such pieces fill a pane, and one is shaped in a small part of a
/// frame.
const PIECE: usize = 128;

/// The pieces of one line.
#[derive(Debug)]
pub struct Columns {
    /// Where each piece starts. Empty while every byte is one column.
    starts: Vec<Start>,
    length: usize,
    width: usize,
}

#[derive(Clone, Copy, Debug)]
struct Start {
    byte: usize,
    column: usize,
}

impl Columns {
    /// Cut a line, without its line ending.
    pub fn of(line: &str) -> Self {
        let mut starts = Vec::new();
        let width = if plain(line) {
            line.len()
        } else {
            starts.push(Start { byte: 0, column: 0 });
            let mut last = 0;
            walk(line, |byte, column| {
                if byte - last >= PIECE {
                    starts.push(Start { byte, column });
                    last = byte;
                }
            })
        };
        Self {
            starts,
            length: line.len(),
            width,
        }
    }

    /// The columns of the whole line.
    pub fn width(&self) -> usize {
        self.width
    }

    /// How many pieces there are: at least one.
    pub fn pieces(&self) -> usize {
        match self.starts.len() {
            0 => self.length.div_ceil(PIECE).max(1),
            pieces => pieces,
        }
    }

    /// The bytes of a piece.
    pub fn bytes(&self, piece: usize) -> Range<usize> {
        let start = |piece: usize| match self.starts.is_empty() {
            true => (piece * PIECE).min(self.length),
            false => self.starts.get(piece).map_or(self.length, |s| s.byte),
        };
        start(piece)..start(piece + 1)
    }

    /// The column a piece starts at.
    pub fn column(&self, piece: usize) -> usize {
        self.starts
            .get(piece)
            .map_or_else(|| (piece * PIECE).min(self.width), |start| start.column)
    }

    /// The piece that covers a column, the last one past the end.
    pub fn at_column(&self, column: usize) -> usize {
        match self.starts.is_empty() {
            true => (column / PIECE).min(self.pieces() - 1),
            false => self.starts.partition_point(|s| s.column <= column) - 1,
        }
    }

    /// The piece that holds a byte, the last one for the end of the line.
    pub fn at_byte(&self, byte: usize) -> usize {
        match self.starts.is_empty() {
            true => (byte / PIECE).min(self.pieces() - 1),
            false => self.starts.partition_point(|s| s.byte <= byte) - 1,
        }
    }
}

/// The columns of a line, without cutting it.
pub fn width(line: &str) -> usize {
    if plain(line) {
        line.len()
    } else {
        walk(line, |_, _| {})
    }
}

/// The columns of the widest line. This looks at all of the text, so it belongs
/// in the background.
pub fn widest(text: &Text) -> usize {
    let lines = (0..text.lines()).map(|line| width(&text.slice(text.line(line))));
    lines.max().unwrap_or(0)
}

/// Whether every byte is one column.
fn plain(line: &str) -> bool {
    line.is_ascii() && memchr::memchr(b'\t', line.as_bytes()).is_none()
}

/// Tell `each` where every character starts, and return the columns of all.
fn walk(line: &str, mut each: impl FnMut(usize, usize)) -> usize {
    let bytes = line.as_bytes();
    let (mut byte, mut column) = (0, 0);
    while byte < bytes.len() {
        each(byte, column);
        // Nothing can join two ASCII characters.
        if bytes[byte].is_ascii() && bytes.get(byte + 1).is_none_or(u8::is_ascii) {
            column = match bytes[byte] {
                b'\t' => (column / TAB + 1) * TAB,
                _ => column + 1,
            };
            byte += 1;
        } else {
            let cluster = line[byte..].graphemes(true).next().unwrap_or_default();
            column = match cluster {
                "\t" => (column / TAB + 1) * TAB,
                _ => column + cluster.width(),
            };
            byte += cluster.len();
        }
    }
    column
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_counts_as_wide_as_it_is_drawn_and_a_tab_ends_at_a_stop() {
        for (line, columns) in [
            ("", 0),
            ("ab", 2),
            ("a\tb", 5),
            ("\t\tb", 9),
            ("漢字", 4),
            ("e\u{301}x", 2),
            ("👩‍👩‍👧x", 3),
            ("漢\tb", 5),
        ] {
            assert_eq!(width(line), columns, "{line:?}");
            assert_eq!(Columns::of(line).width(), columns, "{line:?}");
        }
    }

    #[test]
    fn the_widest_line_is_the_one_with_the_most_columns() {
        assert_eq!(widest(&Text::new("")), 0);
        assert_eq!(widest(&Text::new("abcde\n\t漢\nabc")), 6);
    }

    #[test]
    fn a_long_line_is_cut_between_characters_and_each_piece_is_found() {
        for unit in ["abc ", "漢e\u{301}\t", "👩‍👩‍👧 ", "a\t"] {
            let line = unit.repeat(700);
            let columns = Columns::of(&line);
            assert!(columns.pieces() > 5, "{unit:?}");
            let mut end = 0;
            for piece in 0..columns.pieces() {
                let bytes = columns.bytes(piece);
                assert_eq!(bytes.start, end, "{unit:?}");
                assert!(!bytes.is_empty(), "{unit:?}");
                end = bytes.end;
                assert_eq!(columns.at_byte(bytes.start), piece);
                assert_eq!(columns.at_byte(bytes.end - 1), piece);
                assert_eq!(columns.at_column(columns.column(piece)), piece);
                assert_eq!(columns.column(piece), width(&line[..bytes.start]));
            }
            assert_eq!(end, line.len());
            assert_eq!(columns.at_byte(line.len()), columns.pieces() - 1);
            assert_eq!(columns.at_column(usize::MAX), columns.pieces() - 1);
        }
    }
}
