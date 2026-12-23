//! Where the cursor goes from where it is.
//!
//! A motion only reads the text and its rows, so the same one moves the
//! cursor, draws a selection, or tells how much a key deletes. All of them are
//! those of VS Code, on every system.
//!
//! A cursor stands at the start of a character, at the end of a line, or below
//! the last line feed: that place is no line and has no row, but the line and
//! row number after the last ones.

#[cfg(test)]
mod tests;

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::{
    columns,
    rows::{Row, Rows},
    text::{Selection, Sort, Text, sort},
};

/// A way to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// A character back, or to the end of the line above.
    Left,
    /// A character on, or to the start of the line below.
    Right,
    /// To the start of a word.
    WordLeft,
    /// To the end of a word.
    WordRight,
    /// To the first character of the line that is no blank. From there, to the
    /// start of the line.
    LineStart,
    /// To the end of the line.
    LineEnd,
    /// Some rows up: one, or as many as a page has.
    Up(usize),
    /// Some rows down.
    Down(usize),
    /// To the start of the text.
    Start,
    /// To the end of the text.
    End,
}

/// What is selected after a motion, with `extend` from the same anchor, and
/// the column that Up and Down keep to. That is not where they stand in a
/// line that is shorter, so it is to be given to the next motion, but only if
/// nothing else has happened in between.
pub fn go(
    text: &Text,
    rows: &Rows,
    motion: Motion,
    (selection, aimed): (Selection, Option<usize>),
    extend: bool,
) -> (Selection, Option<usize>) {
    let Range { start, end } = selection.bytes();
    // A selection is left at the end the motion points to.
    let leaves = !extend && start < end;
    let from = match motion {
        Motion::Left | Motion::Up(_) if leaves => start,
        Motion::Right | Motion::Down(_) if leaves => end,
        _ => selection.head,
    };
    // An edit can have made one character of those on both sides of it.
    let byte = text.stop(from);
    let column = || {
        let aimed = aimed.filter(|_| from == selection.head);
        aimed.unwrap_or_else(|| column_of(text, byte))
    };
    let (head, aimed) = match motion {
        Motion::Left | Motion::Right if leaves => (byte, None),
        // Back at the start of the character it was in, it has gone one.
        Motion::Left if byte < from => (byte, None),
        Motion::Left => (left(text, byte), None),
        Motion::Right => (right(text, byte), None),
        Motion::WordLeft => (word_left(text, byte, false), None),
        Motion::WordRight => (word_right(text, byte, false), None),
        Motion::LineStart => (line_start(text, byte), None),
        Motion::LineEnd => (text.line(text.line_of(byte)).end, None),
        Motion::Up(count) => {
            let column = column();
            (up(text, rows, byte, count, column), Some(column))
        }
        Motion::Down(count) => {
            let column = column();
            (down(text, rows, byte, count, column), Some(column))
        }
        Motion::Start => (text.first(), None),
        Motion::End => (text.end(), None),
    };
    let head = head.max(text.first());
    let anchor = if extend { selection.anchor } else { head };
    // At an end that is already reached there is nothing left to aim at.
    (Selection { anchor, head }, aimed.filter(|_| head != byte))
}

pub(crate) fn left(text: &Text, byte: usize) -> usize {
    let line = text.line_of(byte);
    if byte > text.start_of(line) {
        return text.stop(byte - 1);
    }
    line.checked_sub(1)
        .map_or(byte, |above| text.line(above).end)
}

pub(crate) fn right(text: &Text, byte: usize) -> usize {
    match text.past(byte) {
        past if past > byte => past,
        _ => text.start_of(text.line_of(byte) + 1),
    }
}

/// Where a word starts, or where a key that `deletes` one goes back to.
pub(crate) fn word_left(text: &Text, byte: usize, deletes: bool) -> usize {
    let start = text.start_of(text.line_of(byte));
    let byte = if byte == start {
        left(text, byte)
    } else {
        byte
    };
    let start = text.start_of(text.line_of(byte));
    let before = text.slice(start..byte);
    let behind = text.slice(byte..text.past(byte));
    byte - over_word(before.graphemes(true).rev(), &behind, deletes)
}

/// Where a word ends, or as far as a key that `deletes` one goes.
pub(crate) fn word_right(text: &Text, byte: usize, deletes: bool) -> usize {
    let end = text.line(text.line_of(byte)).end;
    let byte = if byte == end { right(text, byte) } else { byte };
    let Range { start, end } = text.line(text.line_of(byte));
    let after = text.slice(byte..end);
    let behind = if byte > start {
        text.stop(byte - 1)
    } else {
        byte
    };
    byte + over_word(after.graphemes(true), &text.slice(behind..byte), deletes)
}

/// The bytes over the next word and the blanks before it, given the characters
/// of the line as they come, and the one behind the cursor. Signs that stand
/// together are a word as well, but one alone goes with the word after it. A
/// key that `deletes` takes less: several blanks, or one sign, alone.
fn over_word<'a>(characters: impl Iterator<Item = &'a str>, behind: &str, deletes: bool) -> usize {
    // An accent is not the first of the characters it is part of.
    let sort = |character: &str| character.chars().next().and_then(sort);
    let mut characters = characters.peekable();
    let mut bytes = 0;
    let mut pass = |wanted: Sort| {
        let mut count = 0;
        let same = |next: &&str| sort(next).is_none_or(|sort| sort == wanted);
        while let Some(character) = characters.next_if(same) {
            bytes += character.len();
            count += 1;
        }
        count
    };
    let blanks = pass(Sort::Blank);
    if deletes && blanks > 1 {
        return bytes;
    }
    let signs = pass(Sort::Other);
    let among_signs = blanks == 0 && sort(behind) == Some(Sort::Other);
    if signs == 0 || signs == 1 && !among_signs && !deletes {
        pass(Sort::Word);
    }
    bytes
}

fn line_start(text: &Text, byte: usize) -> usize {
    let line = text.line_of(byte);
    let blanks = text.blanks(line);
    if blanks.end == byte || blanks.end == text.line(line).end {
        blanks.start
    } else {
        blanks.end
    }
}

fn up(text: &Text, rows: &Rows, byte: usize, count: usize, column: usize) -> usize {
    let line = text.line_of(byte);
    let row = rows.row_of(line).checked_sub(count);
    let above = row.and_then(|row| near(text, rows, row).0);
    match above.filter(|above| *above < line) {
        Some(above) => at_column(text, above, column),
        // The start of the first line that is not folded away.
        None => text.start_of(near(text, rows, 0).1.min(line)),
    }
}

fn down(text: &Text, rows: &Rows, byte: usize, count: usize, column: usize) -> usize {
    let line = text.line_of(byte);
    let (_, below) = near(text, rows, rows.row_of(line) + count);
    if below > line && below <= text.line_of(text.end()) {
        return at_column(text, below, column);
    }
    // The end of the last one that is not.
    let (last, _) = near(text, rows, rows.count_rows().saturating_sub(1));
    text.line(last.map_or(line, |last| last.max(line))).end
}

/// The line of the text on a row. Where there is none, for a fold or a line
/// taken out, the one above it and the one below. The one below the last row
/// is the place after the last line feed, if the text has one.
fn near(text: &Text, rows: &Rows, row: usize) -> (Option<usize>, usize) {
    let hidden = match rows.row(row) {
        Some(Row::Same { current, .. } | Row::Added { current, .. }) => {
            return (Some(current), current);
        }
        Some(Row::Fold(lines)) => lines,
        Some(Row::Removed { change, .. }) => {
            let start = rows.changes()[change].current.start;
            start..start
        }
        None => text.lines()..text.lines(),
    };
    (hidden.start.checked_sub(1), hidden.end)
}

/// The column a place in its line is at, estimated.
pub(crate) fn column_of(text: &Text, byte: usize) -> usize {
    columns::width(&text.slice(text.start_of(text.line_of(byte))..byte))
}

/// The place in a line that is nearest to a column.
pub(crate) fn at_column(text: &Text, line: usize, column: usize) -> usize {
    let bytes = text.line(line);
    bytes.start + columns::nearest(&text.slice(bytes), column)
}
