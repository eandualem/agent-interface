//! Letters, as the input method of the system brings them.
//!
//! It counts in UTF-16 units from the start of the file. The text finds the place
//! of one without reading what is before it, so a letter costs the same at the end
//! of a long file.

use std::ops::Range;

use agent_interface_code_text::{
    text::Selection,
    undo::{Kind, Typed},
};
use gpui::{Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window};

use super::Surface;

/// The most that is handed out at once, in UTF-16 units: no more than 64 KiB.
/// Nobody who composes a word looks further around it.
const MOST: usize = 1 << 14;

/// What may be put into a file. A sign that does something and is not to be seen
/// is none of it.
fn letters(text: &str) -> String {
    let is_letter = |c: &char| !c.is_control() || matches!(c, '\n' | '\t');
    text.chars().filter(is_letter).collect()
}

impl Surface {
    fn bytes_of(&self, units: Range<usize>) -> Range<usize> {
        let text = self.open.text();
        let start = text.byte_of_utf16(units.start).max(text.first());
        start..text.byte_of_utf16(units.end).max(start)
    }

    fn units_of(&self, bytes: Range<usize>) -> Range<usize> {
        let text = self.open.text();
        text.utf16_of(bytes.start)..text.utf16_of(bytes.end)
    }

    /// Put exactly this in the place of some bytes, and nothing closes itself. The
    /// parts of a word that is composed are one step, as each begins with what is
    /// selected after the one before. Returns the bytes that it has now, which are
    /// none if nobody may type here.
    fn put_letters(
        &mut self,
        bytes: Range<usize>,
        letters: String,
        cx: &mut Context<Self>,
    ) -> Range<usize> {
        let put = bytes.start..bytes.start + letters.len();
        let is_nothing = bytes.is_empty() && letters.is_empty();
        let typed = Typed {
            selection: Selection::at(put.end),
            edits: if is_nothing {
                Vec::new()
            } else {
                vec![(bytes, letters)]
            },
            kind: Kind::Typing,
        };
        if self.type_with(cx, |_| typed) {
            put
        } else {
            0..0
        }
    }
}

impl EntityInputHandler for Surface {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let end = range.end.min(range.start.saturating_add(MOST));
        let bytes = self.bytes_of(range.start..end);
        *actual = Some(self.units_of(bytes.clone()));
        Some(self.open.text().slice(bytes).into_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let selection = self.open.selection();
        Some(UTF16Selection {
            range: self.units_of(selection.bytes()),
            reversed: selection.head < selection.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked().map(|marked| self.units_of(marked))
    }

    /// What was composed stays as it is.
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.mark(None);
        cx.notify();
    }

    /// Nothing is composed after this, also where nothing was left to put in.
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let letters = letters(text);
        let range = range.map(|range| self.bytes_of(range));
        if let Some(bytes) = range.or_else(|| self.marked()) {
            self.put_letters(bytes, letters, cx);
        } else if !letters.is_empty() {
            self.type_with(cx, |open| {
                let (text, selection) = (open.text(), open.selection());
                open.pairs()
                    .insert(text, open.syntax(), selection, &letters)
            });
        }
        self.unmark_text(window, cx);
    }

    /// Without a letter, what was composed goes away again.
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let letters = letters(text);
        let range = range.map(|range| self.bytes_of(range));
        let bytes = match range.or_else(|| self.marked()) {
            Some(bytes) => bytes,
            // What is selected goes only for something else.
            None if letters.is_empty() => return,
            None => self.open.selection().bytes(),
        };
        let put = self.put_letters(bytes, letters, cx);
        self.mark((!put.is_empty()).then_some(put));
    }

    /// Where the words to choose from are shown: at the start of what is composed,
    /// as the last frame drew it, else at the caret.
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.last.typed_at
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
