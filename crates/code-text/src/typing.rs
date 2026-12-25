//! Text put in and taken out at the cursor.

#[cfg(test)]
mod tests;

use std::ops::Range;

use crate::{
    indent, motion,
    syntax::Syntax,
    text::{Selection, Text},
    undo::{Kind, Typed},
};

/// How much a key deletes. At the end of a line it is always the line ending
/// alone, so nothing goes from a line the cursor is not in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// A character, or a step of indentation.
    Character,
    /// A word, or the signs or blanks that stand there.
    Word,
    /// All of the line on that side of the cursor.
    Line,
}

/// Letters typed, in the place of what is selected. A closing bracket that
/// begins its line goes back to the depth of the lines around the block. Keys
/// come in through `Pairs`, so that no pair is missed.
pub(crate) fn insert(
    text: &Text,
    syntax: Syntax<'_>,
    selection: Selection,
    letters: &str,
) -> Typed {
    let mut bytes = selection.bytes();
    if bytes.is_empty() && matches!(letters, ")" | "]" | "}") {
        bytes.start = indent::closing_at(text, syntax, bytes.start);
    }
    replace(bytes, letters.to_owned(), Kind::Typing)
}

/// Text from elsewhere, in the place of what is selected. Its lines end as
/// those of the file do there. A file without any, as one that was cut as a whole
/// to be put in again, says nothing of that: then all end as the first of them does.
pub fn paste(text: &Text, selection: Selection, pasted: &str) -> Typed {
    let bytes = selection.bytes();
    let known = indent::known_ending(text, text.line_of(bytes.start));
    let ending = known.unwrap_or_else(|| {
        let first = pasted.find(['\r', '\n']).unwrap_or(pasted.len());
        match pasted[first..].starts_with("\r\n") {
            true => "\r\n",
            false => "\n",
        }
    });
    let lines = pasted.replace("\r\n", "\n").replace('\r', "\n");
    replace(bytes, lines.replace('\n', ending), Kind::Command)
}

/// Delete what is selected, or else what is before the cursor. Keys come in
/// through `Pairs` here as well.
pub(crate) fn delete_back(text: &Text, selection: Selection, reach: Reach) -> Typed {
    let byte = selection.head;
    let start = text.start_of(text.line_of(byte)).max(text.first());
    let to = match reach {
        _ if byte == start => motion::left(text, byte),
        Reach::Character => indent::back(text, byte).unwrap_or_else(|| motion::left(text, byte)),
        Reach::Word => motion::word_left(text, byte, true).max(start),
        Reach::Line => start,
    };
    delete(selection, to..byte, reach, Kind::DeletingBack)
}

/// Delete what is selected, or else what is after the cursor.
pub fn delete_forward(text: &Text, selection: Selection, reach: Reach) -> Typed {
    let byte = selection.head;
    let end = text.line(text.line_of(byte)).end;
    let to = match reach {
        Reach::Word if byte < end => motion::word_right(text, byte, true),
        Reach::Line if byte < end => end,
        _ => motion::right(text, byte),
    };
    delete(selection, byte..to, reach, Kind::DeletingForward)
}

/// Delete what is selected, or else what is `beside` the cursor. Only characters
/// deleted one by one are taken back together.
pub(crate) fn delete(
    selection: Selection,
    beside: Range<usize>,
    reach: Reach,
    kind: Kind,
) -> Typed {
    let selected = selection.bytes();
    if !selected.is_empty() {
        replace(selected, String::new(), Kind::Command)
    } else if reach == Reach::Character {
        replace(beside, String::new(), kind)
    } else {
        replace(beside, String::new(), Kind::Command)
    }
}

fn replace(bytes: Range<usize>, with: String, kind: Kind) -> Typed {
    let selection = Selection::at(bytes.start + with.len());
    let is_nothing = bytes.is_empty() && with.is_empty();
    Typed {
        edits: if is_nothing {
            Vec::new()
        } else {
            vec![(bytes, with)]
        },
        selection,
        kind,
    }
}
