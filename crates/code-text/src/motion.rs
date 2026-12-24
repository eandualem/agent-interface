//! Where the cursor goes from where it is.
//!
//! A motion only reads the text and its rows, so the same one moves the
//! cursor, draws a selection, or tells how much a key deletes. All of them are
//! those of VS Code, on every system.
//!
//! A cursor stands at the start of a character, at the end of a line, or below
//! the last line feed: that place is no line and has no row, but the line and
//! row number after the last ones.
//!
//! Where a line is broken to fit the view, one byte is two places: the end of a
//! screen line and the start of the next one. Which of them a motion went to is
//! its [`Side`]. The start and the end of a line, up and down go by screen
//! lines, and all others by the whole line.

#[cfg(test)]
mod tests;

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::{
    columns,
    rows::{Row, Rows},
    text::{Selection, Sort, Text, sort},
    walk::{Part, Walk},
    wraps::{Side, screen_line},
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
    /// start of the line. On a screen line further down, to the start of that.
    LineStart,
    /// To the end of the screen line.
    LineEnd,
    /// Some screen lines up: one, or as many as a page has.
    Up(usize),
    /// Some screen lines down.
    Down(usize),
    /// To the start of the text.
    Start,
    /// To the end of the text.
    End,
}

/// What a motion leaves to the next one, but only if nothing else has happened
/// in between.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Aimed {
    /// The column that Up and Down keep to. That is not where they stand in a
    /// line that is shorter.
    pub column: Option<usize>,
    /// Which screen line the cursor is on, where one ends and another starts.
    pub side: Side,
}

/// What is selected after a motion, with `extend` from the same anchor, and
/// what it leaves to the next one.
pub fn go(
    walk: &Walk,
    motion: Motion,
    (selection, aimed): (Selection, Aimed),
    extend: bool,
) -> (Selection, Aimed) {
    let text = walk.text;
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
    // What was left is of the head, not of the other end.
    let aimed = (from == selection.head).then_some(aimed);
    let Aimed { column, side } = aimed.unwrap_or_default();
    let on = || screen_line(text, walk.room, byte, side);
    let column = || column.unwrap_or_else(|| columns::width(&text.slice(on().start..byte)));
    let line = text.line_of(byte);
    let part = || walk.part(walk.rows.row_of(line), byte, side);
    let after = |head| ((head, Side::After), None);
    let ((head, now), kept) = match motion {
        Motion::Left | Motion::Right if leaves => after(byte),
        // Back at the start of the character it was in, it has gone one.
        Motion::Left if byte < from => after(byte),
        Motion::Left => after(left(text, byte)),
        Motion::Right => after(right(text, byte)),
        Motion::WordLeft => after(word_left(text, byte, false)),
        Motion::WordRight => after(word_right(text, byte, false)),
        Motion::LineStart => after(line_start(text, &on(), byte)),
        Motion::LineEnd => {
            let on = on();
            (place(text, &on, on.end), None)
        }
        Motion::Up(count) => {
            let column = column();
            (up(walk, line, part(), count, column), Some(column))
        }
        Motion::Down(count) => {
            let column = column();
            (down(walk, line, part(), count, column), Some(column))
        }
        Motion::Start => after(text.first()),
        Motion::End => after(text.end()),
    };
    let head = head.max(text.first());
    let anchor = if extend { selection.anchor } else { head };
    let aimed = Aimed {
        // At an end that is already reached there is nothing left to aim at.
        // Over a break the byte stays the same, and it still went somewhere.
        column: kept.filter(|_| (head, now) != (byte, side)),
        side: now,
    };
    (Selection { anchor, head }, aimed)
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

/// The start of a screen line. In the first one of a line, that is where the
/// words begin, and from there the start of the line.
fn line_start(text: &Text, on: &Range<usize>, byte: usize) -> usize {
    let line = text.line_of(on.start);
    if on.start > text.start_of(line) {
        return on.start;
    }
    let blanks = text.blanks(line);
    if blanks.end == byte || blanks.end >= on.end {
        blanks.start
    } else {
        blanks.end
    }
}

/// A place on a screen line. Its end is where the next one starts, if it is not
/// the last one of its line.
fn place(text: &Text, on: &Range<usize>, byte: usize) -> (usize, Side) {
    let is_break = byte == on.end && byte < text.line(text.line_of(on.start)).end;
    (byte, if is_break { Side::Before } else { Side::After })
}

/// The place on a screen line that is nearest to a column of it.
fn nearest(text: &Text, on: &Range<usize>, column: usize) -> (usize, Side) {
    let byte = on.start + columns::nearest(&text.slice(on.clone()), column);
    place(text, on, byte)
}

/// Up from the line and the screen line that the cursor is on.
fn up(walk: &Walk, line: usize, from: Part, count: usize, column: usize) -> (usize, Side) {
    let (text, rows) = (walk.text, walk.rows);
    let others = count.checked_sub(1);
    let Some(part) = others.and_then(|others| walk.up(from).nth(others)) else {
        return first(text, rows, line);
    };
    match near(text, rows, part.row) {
        (Some(there), below) if there == below => nearest(text, &part.bytes, column),
        // The last screen line above a fold or lines taken out.
        (Some(above), _) => {
            let end = text.line(above).end;
            nearest(
                text,
                &screen_line(text, walk.room, end, Side::Before),
                column,
            )
        }
        (None, _) => first(text, rows, line),
    }
}

/// The start of the first line that is not folded away.
fn first(text: &Text, rows: &Rows, line: usize) -> (usize, Side) {
    let (_, first) = near(text, rows, 0);
    (text.start_of(first.min(line)), Side::After)
}

/// Down from there.
fn down(walk: &Walk, line: usize, from: Part, count: usize, column: usize) -> (usize, Side) {
    let (text, rows) = (walk.text, walk.rows);
    let part = walk.down(from).nth(count);
    let row = part.as_ref().map_or(rows.count_rows(), |part| part.row);
    let (there, below) = near(text, rows, row);
    if let Some(part) = part.filter(|_| there == Some(below)) {
        return nearest(text, &part.bytes, column);
    }
    if below > line && below <= text.line_of(text.end()) {
        // The first screen line below a fold or lines taken out.
        let start = text.start_of(below);
        return nearest(
            text,
            &screen_line(text, walk.room, start, Side::After),
            column,
        );
    }
    // The end of the last line that is not folded away.
    let (last, _) = near(text, rows, rows.count_rows().saturating_sub(1));
    let end = text.line(last.map_or(line, |last| last.max(line))).end;
    (end, Side::After)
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
