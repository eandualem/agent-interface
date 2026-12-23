//! From one change to the next, and which one the reader is at.

use agent_interface_code_text::{
    place::{Place, top_of},
    rows::{At, Hunk},
};
use gpui::Context;

use super::{GoTo, Surface, SurfaceEvent, element::in_sight};

/// How far down the view a change is put, so that what leads to it is in sight.
const PUT_AT: f64 = 0.3;

/// How far down the view a change has to start for the reader to be at it.
const READ_AT: f64 = 0.4;

/// The change last gone to. The reader is at it as long as neither it nor the
/// view has moved: near the end of a file a change cannot be put where it is
/// read, and in the whole file several can share a row.
pub(super) struct Stepped {
    /// Not its number, which another change above it moves.
    change: Hunk,
    place: Place,
}

impl Surface {
    /// Go to the change after the one the reader is at. After the last one it
    /// asks for the next file. Before the first comparison nobody knows which
    /// of the two it is to be, and nothing happens.
    pub(super) fn next_change(&mut self, cx: &mut Context<Self>) {
        if !self.open.is_compared() {
            return;
        }
        // Not the change the reader is said to be at: that can be the first
        // one while it is still far below.
        let from = match self.stepped_to() {
            Some(change) => At::Change(change),
            None => At::Row(self.row_read()),
        };
        match self.open.rows().next_change(from) {
            Some(change) => {
                self.put(change);
                cx.notify();
            }
            None => cx.emit(SurfaceEvent::NextFile),
        }
    }

    /// Go back to the start of the change the reader is at, if that is above
    /// the view, else to the change before it. Before the first one it asks
    /// for the file before.
    pub(super) fn previous_change(&mut self, cx: &mut Context<Self>) {
        if !self.open.is_compared() {
            return;
        }
        let (rows, heights) = (self.open.rows(), self.heights());
        let (top, _) = self.open.place().scrolled(rows, heights);
        let to = self.change_at().and_then(|at| {
            let row = rows.row_of_change(at);
            if row.is_some_and(|row| top_of(rows, heights, row) < top) {
                Some(at)
            } else {
                rows.previous_change(At::Change(at))
            }
        });
        match to {
            Some(change) => {
                self.put(change);
                cx.notify();
            }
            None => cx.emit(SurfaceEvent::PreviousFile),
        }
    }

    /// Go to the first or the last change. In a file that was just opened this
    /// waits for the first comparison, unless the reader scrolls or clicks
    /// before it. A file without changes stays where it is.
    pub(super) fn go_to_change(&mut self, change: GoTo, cx: &mut Context<Self>) {
        self.wanted = Some(change);
        self.go_to_wanted();
        cx.notify();
    }

    /// Go to the change that is wanted, as soon as the changes and the height
    /// of the view are known.
    pub(super) fn go_to_wanted(&mut self) {
        if !self.open.is_compared() || self.heights().view <= 0.0 {
            return;
        }
        let last = self.open.rows().changes().len().checked_sub(1);
        if let (Some(wanted), Some(last)) = (self.wanted.take(), last) {
            self.put(match wanted {
                GoTo::First => 0,
                GoTo::Last => last,
            });
        }
    }

    /// Put the start of a change where it is read.
    fn put(&mut self, number: usize) {
        let (rows, heights) = (self.open.rows(), self.heights());
        let change = rows.changes()[number].clone();
        if let Some(row) = rows.row_of_change(number) {
            let top = top_of(rows, heights, row) - PUT_AT * heights.view;
            self.open.scroll_to(heights, top);
        }
        self.stepped = Some(Stepped {
            change,
            place: *self.open.place(),
        });
    }

    /// Say at which change the reader is, if that is not what was said last.
    pub(super) fn tell_change(&mut self, cx: &mut Context<Self>) {
        if !self.open.is_compared() {
            return;
        }
        let of = self.open.rows().changes().len();
        let change = self.change_at().unwrap_or(0);
        if self.told != Some((change, of)) {
            self.told = Some((change, of));
            cx.emit(SurfaceEvent::Moved { change, of });
        }
    }

    /// The change the reader is at: the one gone to, else the last that starts
    /// above where they read, else the first.
    fn change_at(&self) -> Option<usize> {
        let rows = self.open.rows();
        self.stepped_to()
            // From the row below, as one that starts on this row counts.
            .or_else(|| rows.previous_change(At::Row(self.row_read() + 1)))
            .or_else(|| (!rows.changes().is_empty()).then_some(0))
    }

    /// The change last gone to, if the reader is still there.
    fn stepped_to(&self) -> Option<usize> {
        let Stepped { change, place } = self.stepped.as_ref()?;
        let changes = self.open.rows().changes();
        let start = change.current.start;
        let number = changes
            .binary_search_by_key(&start, |change| change.current.start)
            .ok()?;
        (place == self.open.place() && changes[number] == *change).then_some(number)
    }

    /// The row the reader is taken to read, or the last one above it.
    fn row_read(&self) -> usize {
        let (rows, place, heights) = (self.open.rows(), *self.open.place(), self.heights());
        let line = READ_AT * heights.view;
        let above = in_sight(rows, place, heights)
            .take_while(|placed| placed.top <= line)
            .count();
        place.at(rows, heights).0 + above.saturating_sub(1)
    }
}
