//! One change taken back: the lines of the base text in the place of those put in.

use std::ops::Range;

use crate::{
    rows::{Hunk, Rows},
    text::{Edited, Selection, Text},
    undo::{Kind, Typed},
};

/// Put the lines of the base text back in the place of one change between it and
/// `text`. They are whole and have the endings they had, so once every change is put
/// back the text has the bytes of the base, also at a last line without a line feed and
/// at a mark that the file starts with. The cursor stands at the start of the change.
pub fn put_back(base: &Text, text: &Text, change: &Hunk) -> Typed {
    let put_in = bytes(text, &change.current);
    let taken_out = base.slice(bytes(base, &change.base));
    Typed {
        selection: Selection::at(put_in.start),
        edits: vec![(put_in, taken_out.into_owned())],
        kind: Kind::Command,
    }
}

/// Take the change out of `rows` that an edit has put back, if it did just that. The
/// others only move, and nothing is compared for it, however long they are. Returns
/// `false` for any other edit.
pub(super) fn follow(rows: &mut Rows, base: &Text, edited: &Edited) -> bool {
    let Some(number) = change_put_back(rows.changes(), base, edited) else {
        return false;
    };
    let change = &rows.changes()[number];
    let longer = change.base.len() as isize - change.current.len() as isize;
    rows.replace(number..number + 1, Vec::new(), longer);
    true
}

/// The number of the change whose lines were replaced by those of the base text, all of
/// them and nothing else. An edit tells its lines with the one below them, so this goes
/// by its bytes.
fn change_put_back(changes: &[Hunk], base: &Text, edited: &Edited) -> Option<usize> {
    let (gone, put_in) = edited.only()?;
    let before = edited.before();
    let line = before.line_of(gone.start);
    let number = changes.binary_search_by_key(&line, |change| change.current.start);
    let number = number.ok()?;
    let change = &changes[number];
    let wanted = bytes(base, &change.base);
    let is_put_back = gone == bytes(before, &change.current)
        && put_in.len() == wanted.len()
        && edited.after().slice(put_in) == base.slice(wanted);
    is_put_back.then_some(number)
}

/// The bytes of some lines, with their endings.
fn bytes(text: &Text, lines: &Range<usize>) -> Range<usize> {
    text.start_of(lines.start)..text.start_of(lines.end)
}

#[cfg(test)]
mod tests;
