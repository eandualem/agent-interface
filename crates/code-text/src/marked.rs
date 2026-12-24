//! Texts as tests write them, with the cursor in them.

use crate::{
    text::{Selection, Text},
    undo::Typed,
};

/// The cursor, and what is selected reaches to it from [`ANCHOR`].
const CURSOR: char = '|';
const ANCHOR: char = '¦';

/// A text, and what is selected in it.
pub(crate) fn read(marked: &str) -> (Text, Selection) {
    let place = |mark: char| {
        let above = marked.find(mark)?;
        let others = marked[..above]
            .chars()
            .filter(|c| [CURSOR, ANCHOR].contains(c));
        Some(above - others.map(char::len_utf8).sum::<usize>())
    };
    let head = place(CURSOR).expect("a cursor");
    let anchor = place(ANCHOR).unwrap_or(head);
    let text = Text::new(&marked.replace([CURSOR, ANCHOR], ""));
    (text, Selection { anchor, head })
}

/// The other way round.
pub(crate) fn write(text: &Text, selection: Selection) -> String {
    let mut marked: String = text.chunks().collect();
    let Selection { anchor, head } = selection;
    marked.insert(head, CURSOR);
    if anchor != head {
        let behind = if anchor > head { CURSOR.len_utf8() } else { 0 };
        marked.insert(anchor + behind, ANCHOR);
    }
    marked
}

/// The text after a command.
pub(crate) fn after(marked: &str, command: impl FnOnce(&Text, Selection) -> Typed) -> String {
    let (mut text, selection) = read(marked);
    let typed = command(&text, selection);
    text.edit(&typed.edits);
    write(&text, typed.selection)
}
