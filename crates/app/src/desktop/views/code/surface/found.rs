//! From one place of a text that is looked for to the next. Where it stands is found
//! outside: see `views/code/find.rs`.

use std::ops::Range;

use agent_interface_code_text::{
    rows::{Mode, Row},
    text::{Selection, Text},
};
use gpui::Context;

use super::{Surface, caret::Follow};

/// What a search is asked from.
pub(in super::super) struct Asked {
    pub(in super::super) text: Text,
    /// What is selected. Where nothing is: the cursor if that is in sight, else where
    /// the view starts.
    pub(in super::super) from: Range<usize>,
}

impl Surface {
    /// How often the person has put the cursor somewhere or typed. A search that they
    /// asked for before that is over.
    pub(in super::super) fn touched(&self) -> usize {
        self.touched
    }

    /// Whether the person has done something in the text, or something was found there.
    pub(in super::super) fn is_used(&self) -> bool {
        self.touched > 0 || !self.open.selection().bytes().is_empty()
    }

    /// What a search would be asked from now.
    pub(in super::super) fn asked(&self) -> Asked {
        let (selected, cursor) = (self.open.selection().bytes(), self.caret_part());
        let is_in_sight = || self.sight().lines.iter().any(|line| line.part == cursor);
        let from = if !selected.is_empty() || is_in_sight() {
            selected
        } else {
            let (line, byte) = self.first_place();
            let start = self.open.text().start_of(line) + byte;
            start..start
        };
        let text = self.open.text().clone();
        Asked { text, from }
    }

    /// Select a place that was found in the text of this `version`, and have it in sight
    /// in the next frame, also if it is folded away. Without one nothing stays selected,
    /// as what was found before would seem to be this. Returns `false` if the text is
    /// another one by now.
    pub(in super::super) fn show_found(
        &mut self,
        version: u64,
        place: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = self.open.text();
        if text.version() != version {
            return false;
        }
        cx.notify();
        (self.drag, self.removed) = (None, None);
        let Some(place) = place else {
            let start = self.open.selection().bytes().start;
            self.open.select(self.heights(), Selection::at(start));
            return true;
        };
        let place = text.whole_characters(place);
        // The cursor is at its start, as that has to be in sight where it is long.
        let selection = Selection {
            anchor: place.end,
            head: place.start,
        };
        self.open.select(self.heights(), selection);
        self.leave_put_back();
        self.unfold_line_of(place.start);
        (self.wanted, self.switched) = (None, None);
        self.follow = Some(Follow::Selected);
        true
    }

    /// Whether a line of the current text is in no fold.
    fn is_out_of_folds(&self, line: usize) -> bool {
        let rows = self.open.rows();
        !matches!(rows.row(rows.row_of(line)), Some(Row::Fold(_)))
    }

    #[cfg(test)]
    pub(in super::super) fn shows_line(&self, line: usize) -> bool {
        self.is_out_of_folds(line)
    }

    fn unfold_line_of(&mut self, byte: usize) {
        if self.open.mode() == Mode::Changed {
            self.open.unfold(self.open.text().line_of(byte));
        }
    }

    /// Have selected what is selected in the view of the same text that this one is to
    /// replace, and not in a fold if it is in none there. What that is still to scroll to
    /// this one scrolls to. Asked again, as more can happen there until it is replaced.
    pub(super) fn select_as(&mut self, before: &Self) {
        self.touched = before.touched;
        let selection = before.open.selection();
        let is_same = self.open.text().version() == before.open.text().version();
        if !is_same || self.stays() {
            return;
        }
        self.follow = before.follow;
        let is_nothing = |selection: Selection| selection.bytes().is_empty();
        if is_nothing(selection) && is_nothing(self.open.selection()) {
            return;
        }
        self.open.select(self.heights(), selection);
        if before.is_out_of_folds(before.open.text().line_of(selection.head)) {
            self.unfold_line_of(selection.head);
        }
    }
}
