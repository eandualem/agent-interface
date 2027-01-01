//! The caret, which is there while a person can type.
//!
//! Who only reads has none: Space and the arrows scroll, and a letter does
//! nothing, also right after some lines were selected to be copied. It comes with
//! a click that selects nothing, or with Enter, and goes with Escape. While
//! something else has the keyboard, as a button beside the text while it is
//! pressed, the caret stays where it is and is not drawn.

use std::ops::Range;

use agent_interface_code_text::{
    columns::TAB,
    rows::Row,
    text::Selection,
    walk::{Part, sight::Shown},
    wraps,
};
use gpui::{Context, Subscription, Window};

use super::{
    Surface,
    lines::{Lines, Side, Stretch, width},
};

/// The columns that stay in sight on both sides of the caret.
const SPARE: usize = TAB;

pub(super) struct Caret {
    /// What an input method has put in and may still change, in bytes. Only until
    /// something else is done to the text or the cursor, or has the keyboard.
    marked: Option<Range<usize>>,
    /// It is to be in sight in the next frame.
    moved: bool,
    _leaves: Subscription,
}

impl Surface {
    /// Whether what is typed goes into the text.
    pub(in super::super) fn has_caret(&self) -> bool {
        self.caret.is_some()
    }

    /// Let the person type where the cursor is.
    pub(in super::super) fn bring_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_caret() {
            return;
        }
        self.jobs.stay();
        let leaves = cx.on_blur(&self.focus, window, |surface, window, cx| {
            // A window that goes to the background keeps its focus.
            if !surface.focus.is_focused(window) {
                surface.mark(None);
                cx.notify();
            }
        });
        self.caret = Some(Caret {
            marked: None,
            moved: false,
            _leaves: leaves,
        });
        cx.notify();
    }

    pub(in super::super) fn drop_caret(&mut self, cx: &mut Context<Self>) {
        self.caret = None;
        cx.notify();
    }

    /// The same as a click, for who has only the keys: where the cursor is if that
    /// is in sight, else in the first line that starts in the view. Nothing stays
    /// selected, or the next letter would take its place. Returns `false` if there
    /// is no line of the current text to type in.
    pub(super) fn bring_caret_by_key(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (sight, cursor) = (self.sight(), self.caret_part());
        let is_text = |line: &&Shown| matches!(line.on, Row::Same { .. } | Row::Added { .. });
        let mut lines = sight.lines.iter().filter(is_text);
        let is_below = cursor.row >= self.open.rows().count_rows() && sight.end.is_some();
        let (byte, side) = if is_below || lines.clone().any(|line| line.part == cursor) {
            (self.open.selection().head, self.open.side())
        } else if let Some(line) = lines.find(|line| line.top >= 0.0) {
            (line.part.bytes.start, wraps::Side::After)
        } else {
            return false;
        };
        self.removed = None;
        self.open.select(self.heights(), Selection::at(byte));
        self.open.set_side(side);
        self.bring_caret(window, cx);
        self.caret_moved(cx);
        true
    }

    /// What an input method has put in and may still change.
    pub(in super::super) fn marked(&self) -> Option<Range<usize>> {
        self.caret.as_ref()?.marked.clone()
    }

    pub(super) fn mark(&mut self, bytes: Option<Range<usize>>) {
        if let Some(caret) = &mut self.caret {
            caret.marked = bytes;
        }
    }

    /// The screen line the cursor is on. Below the last line feed that is none,
    /// but the row after the last one.
    pub(super) fn caret_part(&self) -> Part {
        let head = self.open.selection().head;
        let row = self.open.rows().row_of(self.open.text().line_of(head));
        self.walk().part(row, head, self.open.side())
    }

    /// Have the caret in sight in the next frame. A line that was still to be gone
    /// to is not where the person is.
    pub(super) fn caret_moved(&mut self, cx: &mut Context<Self>) {
        (self.wanted, self.switched) = (None, None);
        self.touch();
        self.leave_put_back();
        if let Some(caret) = &mut self.caret {
            caret.moved = true;
        }
        cx.notify();
    }

    /// Scroll to the caret if it was moved since the last frame, or to what was found,
    /// no further than it takes. Sideways this is only known here, as it needs the
    /// shaped text.
    pub(super) fn follow_caret(&mut self, lines: &mut Lines, window: &Window) {
        let is_found = self.unfold_found();
        let moved = self.caret.as_mut().map(|caret| &mut caret.moved);
        if !moved.is_some_and(std::mem::take) && !is_found {
            return;
        }
        let (before, heights) = (*self.open.place(), self.heights());
        if is_found {
            self.open.show_selected(heights);
        } else {
            self.open.show_cursor(heights);
        }
        if before != *self.open.place() {
            self.stepped = None;
        }
        if self.wrap.is_some() {
            return;
        }
        let (text, Selection { anchor, head }) = (self.open.text(), self.open.selection());
        let line = text.line_of(head);
        let Range { start, end } = text.line(line);
        let stretch = Stretch {
            side: Side::Current,
            line,
            before: 0,
            start,
            end,
        };
        let x = lines.x_of(&self.open, stretch, head - start, window);
        let right = if is_found {
            let last = anchor.min(end).max(head);
            lines.x_of(&self.open, stretch, last - start, window)
        } else {
            x
        };
        let shown = width(self.last.text.size.width);
        let spare = (SPARE as f64 * width(lines.advance)).min(shown / 3.0);
        // All of what fits is in sight, where that leaves less room beside it.
        let spare = spare.min(((shown - (right - x)) / 2.0).max(0.0));
        // In a line that has just become the longest this can be further than the
        // last frame could go. The end of the line is known once this one is drawn.
        let before = self.found.filter(|_| is_found).unwrap_or(self.across);
        let across = before.min(self.last.across);
        self.across = across.max(right + spare - shown).min((x - spare).max(0.0));
    }
}

// `debug_bounds` is recorded only with debug assertions.
#[cfg(all(test, debug_assertions))]
mod tests;
