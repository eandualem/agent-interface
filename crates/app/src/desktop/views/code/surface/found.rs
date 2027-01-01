//! From one place of a text that is looked for to the next. Where it stands is found
//! outside: see `views/code/find.rs`.

use std::ops::Range;

use agent_interface_code_text::{
    rows::{Mode, Row},
    text::{Selection, Text},
    walk::sight::Shown,
};
use gpui::Context;

use super::{Surface, Wanted};

/// What a search is asked from.
pub(in super::super) struct Asked {
    pub(in super::super) text: Text,
    /// What is selected. Where nothing is: the caret. Without one, the place of the last
    /// click if that is in sight, else where the view starts.
    pub(in super::super) from: Range<usize>,
}

impl Surface {
    /// How often the person has put the cursor somewhere, typed or gone to a change. A
    /// search that they asked for before that is over.
    pub(in super::super) fn touched(&self) -> usize {
        self.touched
    }

    /// The person does one of these.
    pub(in super::super) fn touch(&mut self) {
        self.touched += 1;
        self.leave_found();
    }

    /// The person goes elsewhere, so what was found need not stay in sight.
    pub(super) fn leave_found(&mut self) {
        self.found = None;
    }

    /// The person looks for something from here on. What was asked for before, and still
    /// waits for the changes to be known, does not lead them away any more.
    pub(in super::super) fn stay_here(&mut self) {
        let leads_away =
            |wanted: &mut Wanted| matches!(wanted, Wanted::Change(_) | Wanted::Pointed { .. });
        self.wanted.take_if(leads_away);
        self.jobs.lead_nowhere();
    }

    /// What a search would be asked from now.
    pub(in super::super) fn asked(&self) -> Asked {
        let (selected, cursor) = (self.open.selection().bytes(), self.caret_part());
        let is_cursor = |line: &Shown| line.part == cursor && !matches!(line.on, Row::Fold(_));
        let is_in_sight = || self.sight().lines.iter().any(is_cursor);
        let from = if !selected.is_empty() || self.has_caret() || is_in_sight() {
            selected
        } else {
            let (line, byte) = self.first_place();
            let start = self.open.text().start_of(line) + byte;
            start..start
        };
        let text = self.open.text().clone();
        Asked { text, from }
    }

    /// Select a place that was found in the text of this `version`. It is in sight from
    /// the next frame on, see [`Surface::unfold_found`]. Without one nothing stays
    /// selected, as what was found before would seem to be this. Returns `false` if the
    /// text is another one by now.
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
        // No further than the last frame went: where all lines fit, that is their start.
        let across = self.across.min(self.last.across);
        self.found = place.is_some().then_some(across);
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
        (self.wanted, self.switched) = (None, None);
        true
    }

    /// Open the fold that hides what was found, for each frame that has it in sight: the
    /// changes can come to be known after it was found, or be others than before.
    /// Whether there is something.
    pub(super) fn unfold_found(&mut self) -> bool {
        let found = self.open.selection().bytes();
        let is_there = self.found.is_some() && !found.is_empty();
        if is_there && self.open.mode() == Mode::Changed {
            self.open.unfold(self.open.text().line_of(found.start));
        }
        is_there
    }

    /// Have selected what is selected in the view of the same text that this one is to
    /// replace. Asked again, as more can happen there until it is replaced.
    pub(super) fn select_as(&mut self, before: &Self) {
        self.touched = before.touched;
        let is_same = self.open.text().version() == before.open.text().version();
        if !is_same || self.stays() {
            return;
        }
        self.found = before.found;
        let (now, selection) = (self.open.selection(), before.open.selection());
        if !now.bytes().is_empty() || !selection.bytes().is_empty() {
            self.open.select(self.heights(), selection);
        }
    }

    /// Whether all of a line of the current text is in sight.
    #[cfg(test)]
    pub(in super::super) fn shows_line(&self, line: usize) -> bool {
        let (row, view) = (self.open.rows().row_of(line), self.heights().view);
        self.sight().lines.iter().any(|shown| {
            let is_whole = shown.top >= 0.0 && shown.bottom() <= view;
            shown.part.row == row && is_whole && !matches!(shown.on, Row::Fold(_))
        })
    }
}
