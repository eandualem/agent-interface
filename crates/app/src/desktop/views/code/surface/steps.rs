//! From one change to the next or to a line, and where the reader is.

use agent_interface_code_text::{
    place::top_of,
    rows::{At, Row},
};
use gpui::Context;

use super::{GoTo, Surface, SurfaceEvent, Wanted, element::in_sight};

/// How far down the view a change is put, so that what leads to it is in sight.
const PUT_AT: f64 = 0.3;

/// How far down the view a change has to start for the reader to be at it.
const READ_AT: f64 = 0.4;

impl Surface {
    /// Go to the change after the one the reader is at. After the last one it
    /// asks for the next file. Before the first comparison nobody knows which
    /// of the two it is to be, and nothing happens, nor before the first frame.
    pub(super) fn next_change(&mut self, cx: &mut Context<Self>) {
        if !self.can_step() {
            return;
        }
        // A step that still waits for the next frame comes first.
        self.go_to_wanted();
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
        if !self.can_step() {
            return;
        }
        self.go_to_wanted();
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
    pub(in super::super) fn go_to_change(&mut self, change: GoTo, cx: &mut Context<Self>) {
        self.go_to(Wanted::Change(change), cx);
    }

    /// Put a line of the current text at the top of the view, or the last one
    /// if there are fewer. If it is folded away, its fold comes there and
    /// stays closed. In a file that was just opened this waits as
    /// [`Surface::go_to_change`] does, and the last call of both counts.
    pub(in super::super) fn go_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        self.go_to(Wanted::Line(line), cx);
    }

    /// The first line of the current text in the view, or the one that is
    /// still to be gone to. Of a fold it is the first one hidden, and where
    /// lines taken out come first, the one after them.
    pub(in super::super) fn first_line(&self) -> usize {
        if let Some(Wanted::Line(line)) = self.wanted {
            return line;
        }
        let rows = self.open.rows();
        let (row, _) = self.open.place().at(rows, self.heights());
        let line = match rows.row(row) {
            Some(Row::Same { current, .. } | Row::Added { current, .. }) => current,
            Some(Row::Fold(hidden)) => hidden.start,
            Some(Row::Removed { change, .. }) => rows.changes()[change].current.start,
            None => 0,
        };
        line.min(self.last_line())
    }

    fn last_line(&self) -> usize {
        self.open.text().lines().saturating_sub(1)
    }

    fn go_to(&mut self, wanted: Wanted, cx: &mut Context<Self>) {
        self.wanted = Some(wanted);
        self.go_to_wanted();
        cx.notify();
    }

    /// Whether the changes and the height of the view are known.
    pub(super) fn can_step(&self) -> bool {
        self.open.is_compared() && self.heights().view > 0.0
    }

    /// Go to what is wanted, as soon as that is possible.
    pub(super) fn go_to_wanted(&mut self) {
        if !self.can_step() {
            return;
        }
        let last = self.open.rows().changes().len().checked_sub(1);
        match (self.wanted.take(), last) {
            (Some(Wanted::Line(line)), _) => self.put_line(line),
            (Some(Wanted::Change(GoTo::First)), Some(_)) => self.put(0),
            (Some(Wanted::Change(GoTo::Last)), Some(last)) => self.put(last),
            (_, None) | (None, _) => {}
        }
    }

    fn put_line(&mut self, line: usize) {
        let (rows, heights) = (self.open.rows(), self.heights());
        // The first line comes with the space and the lines taken out above it.
        let row = match line.min(self.last_line()) {
            0 => 0,
            line => rows.row_of(line),
        };
        let top = match row {
            0 => 0.0,
            row => top_of(rows, heights, row),
        };
        self.open.scroll_to(heights, top);
        (self.stepped, self.switched) = (None, None);
    }

    /// Put the start of a change where it is read.
    fn put(&mut self, number: usize) {
        let (rows, heights) = (self.open.rows(), self.heights());
        let change = rows.changes()[number].clone();
        if let Some(row) = rows.row_of_change(number) {
            let top = top_of(rows, heights, row) - PUT_AT * heights.view;
            self.open.scroll_to(heights, top);
        }
        self.stepped = Some(change);
        // Also where nothing had to be scrolled.
        self.switched = None;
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

    /// The change last gone to, if it is still one and the reader did not scroll.
    pub(super) fn stepped_to(&self) -> Option<usize> {
        let change = self.stepped.as_ref()?;
        let changes = self.open.rows().changes();
        let start = change.current.start;
        let number = changes
            .binary_search_by_key(&start, |change| change.current.start)
            .ok()?;
        (changes[number] == *change).then_some(number)
    }

    /// The row the reader is taken to read, or the last one above it.
    pub(super) fn row_read(&self) -> usize {
        let (rows, place, heights) = (self.open.rows(), *self.open.place(), self.heights());
        let line = READ_AT * heights.view;
        let above = in_sight(rows, place, heights)
            .take_while(|placed| placed.top <= line)
            .count();
        place.at(rows, heights).0 + above.saturating_sub(1)
    }
}
