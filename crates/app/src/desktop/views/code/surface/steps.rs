//! From one change to the next or to a line, and where the reader is.

use agent_interface_code_text::{
    rows::{At, Hunk, Row, Rows},
    walk::sight::Shown,
    wraps,
};
use gpui::Context;

use super::{GoTo, Surface, SurfaceEvent, Wanted};

/// How far down the view a change is put, so that what leads to it is in sight.
const PUT_AT: f64 = 0.3;

/// How far down the view a change has to start for the reader to be at it.
const READ_AT: f64 = 0.4;

/// What the reader was led to last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Stepped {
    /// This change. They are at it even where another starts nearer to where they
    /// read: at the end of a file a change cannot be put there, and in the whole
    /// file several can share a row. Not its number, which another change above it
    /// moves.
    To(Hunk),
    /// Where a change was put back. The cursor stands there, and goes along with what
    /// an agent writes, so nothing else is noted. No longer once they put it elsewhere.
    Back,
}

impl Surface {
    /// Go to the change after the one the reader is at. After the last one it
    /// asks for the next file. Before the first comparison nobody knows which
    /// of the two it is to be, and nothing happens, nor before the first frame.
    pub(in super::super) fn next_change(&mut self, cx: &mut Context<Self>) {
        if !self.can_step() {
            return;
        }
        self.touch();
        // A step that still waits for the next frame comes first.
        self.go_to_wanted();
        // Not the change the reader is said to be at: that can be the first
        // one while it is still far below.
        let rows = self.open.rows();
        let next = match (self.above_put_back(), self.stepped_to()) {
            // By lines, as one that starts just below would be passed over by where
            // they read.
            (Some(above), _) => Some(above).filter(|next| *next < rows.changes().len()),
            (None, Some(change)) => rows.next_change(At::Change(change)),
            (None, None) => rows.next_change(At::Row(self.row_read())),
        };
        match next {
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
    pub(in super::super) fn previous_change(&mut self, cx: &mut Context<Self>) {
        if !self.can_step() {
            return;
        }
        self.touch();
        self.go_to_wanted();
        let (rows, sight) = (self.open.rows(), self.sight());
        let starts_above = |row| {
            sight.lines.first().is_some_and(|first| {
                let is_cut = !first.starts_line() || first.top < 0.0;
                row < first.part.row || row == first.part.row && is_cut
            })
        };
        let to = self.change_at().and_then(|at| {
            if rows.row_of_change(at).is_some_and(starts_above) {
                Some(at)
            } else {
                rows.previous_change(At::Change(at))
            }
        });
        let to = match self.above_put_back() {
            Some(above) => above.checked_sub(1),
            None => to,
        };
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
        self.beside = None;
        self.go_to(Wanted::Change(change), cx);
    }

    /// Put a line of the current text at the top of the view, or the last one
    /// if there are fewer. If it is folded away, its fold comes there and
    /// stays closed. In a file that was just opened this waits as
    /// [`Surface::go_to_change`] does, and the last call of both counts.
    pub(in super::super) fn go_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        let beside = self.beside.take();
        let byte = beside.map_or(0, |(there, byte)| if there == line { byte } else { 0 });
        self.go_to(Wanted::Line(line, byte), cx);
    }

    /// Put a line that somebody asked to see at the top, one of the base text if it
    /// `is_old`. If it is folded away, its fold opens. This waits as the others do, and
    /// for another base that the text is still to be compared with.
    pub(in super::super) fn point_at(&mut self, line: usize, is_old: bool, cx: &mut Context<Self>) {
        self.beside = None;
        self.go_to(Wanted::Pointed { line, is_old }, cx);
    }

    /// Have the cursor in sight, for whoever comes back to what they typed. This
    /// waits as the others do.
    pub(in super::super) fn go_to_cursor(&mut self, cx: &mut Context<Self>) {
        self.beside = None;
        self.go_to(Wanted::Cursor, cx);
    }

    /// The first line of the current text in the view, or the one that is
    /// still to be gone to. Of a fold it is the first one hidden, and where
    /// lines taken out come first, the one after them.
    pub(in super::super) fn first_line(&self) -> usize {
        if let Some((line, _)) = self.wanted_place() {
            return line;
        }
        let rows = self.open.rows();
        let (row, _) = self.open.place().at(&self.walk());
        let line = match rows.row(row) {
            Some(Row::Same { current, .. } | Row::Added { current, .. }) => current,
            Some(Row::Fold(hidden)) => hidden.start,
            Some(Row::Removed { change, .. }) => rows.changes()[change].current.start,
            None => 0,
        };
        line.min(self.last_line())
    }

    /// The same line, and the byte of it that the view starts at. That is 0 but
    /// where the line is broken.
    pub(super) fn first_place(&self) -> (usize, usize) {
        if let Some(place) = self.wanted_place() {
            return place;
        }
        let sight = self.sight();
        let byte = sight.lines.first().map_or(0, |shown| match shown.on {
            Row::Same { .. } | Row::Added { .. } => shown.part.bytes.start - shown.line.start,
            Row::Removed { .. } | Row::Fold(_) => 0,
        });
        (self.first_line(), byte)
    }

    /// The line of the current text that is still to be gone to, and the byte of it.
    fn wanted_place(&self) -> Option<(usize, usize)> {
        match self.wanted? {
            Wanted::Line(line, byte) => Some((line, byte)),
            Wanted::Pointed { line, is_old } => (!is_old).then_some((line, 0)),
            Wanted::Change(_) | Wanted::Cursor => None,
        }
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
        // Another base closes the folds, and an old line is one of the base to come.
        let is_pointed = matches!(self.wanted, Some(Wanted::Pointed { .. }));
        if !self.can_step() || is_pointed && self.jobs.is_rebasing() {
            return;
        }
        let last = self.open.rows().changes().len().checked_sub(1);
        match (self.wanted.take(), last) {
            (Some(Wanted::Line(line, byte)), _) => self.put_line(line, byte),
            (Some(Wanted::Pointed { line, is_old }), _) => self.put_pointed(line, is_old),
            (Some(Wanted::Cursor), _) => self.open.show_cursor(self.heights()),
            (Some(Wanted::Change(GoTo::First)), Some(_)) => self.put(0),
            (Some(Wanted::Change(GoTo::Last)), Some(last)) => self.put(last),
            (_, None) | (None, _) => {}
        }
    }

    fn put_line(&mut self, line: usize, byte: usize) {
        let (heights, last) = (self.heights(), self.last_line());
        // In place of a line that is gone, the last one is read from its start.
        let (line, byte) = if line > last { (last, 0) } else { (line, byte) };
        let (row, start) = (
            self.open.rows().row_of(line),
            self.open.text().start_of(line),
        );
        let part = self.walk().part(row, start + byte, wraps::Side::After);
        if part.bytes.start > start {
            self.open.scroll_to(heights, row, part.bytes.start, 0.0);
        } else {
            // The first line comes with the space and the lines taken out above
            // it.
            let row = if line == 0 { 0 } else { row };
            let below = if row == 0 { heights.head } else { 0.0 };
            self.open.scroll_to(heights, row, 0, below);
        }
        (self.stepped, self.switched) = (None, None);
    }

    /// Put a line at the top that has to be in sight there: its own row, also where many
    /// lines were taken out above it, and from its start.
    fn put_pointed(&mut self, line: usize, is_old: bool) {
        let text = if is_old {
            self.open.base()
        } else {
            self.open.text()
        };
        let Some(last) = text.lines().checked_sub(1) else {
            return self.put_line(0, 0);
        };
        let line = line.min(last);
        let row_in = |rows: &Rows| {
            if is_old {
                rows.row_of_base(line)
            } else {
                rows.row_of(line)
            }
        };
        let rows = self.open.rows();
        if let Some(Row::Fold(hidden)) = rows.row(row_in(rows)) {
            self.open.unfold(hidden.start);
        }
        let (heights, row) = (self.heights(), row_in(self.open.rows()));
        let below = if row == 0 { heights.head } else { 0.0 };
        self.open.scroll_to(heights, row, 0, below);
        self.across = 0.0;
        (self.stepped, self.switched) = (None, None);
    }

    /// Put the start of a change where it is read, and its lines from their start: short
    /// ones would be out of sight where the view was scrolled sideways.
    fn put(&mut self, number: usize) {
        let (rows, heights) = (self.open.rows(), self.heights());
        let change = rows.changes()[number].clone();
        if let Some(row) = rows.row_of_change(number) {
            self.open.scroll_to(heights, row, 0, PUT_AT * heights.view);
        }
        self.across = 0.0;
        self.stepped = Some(Stepped::To(change));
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
        let Some(Stepped::To(change)) = &self.stepped else {
            return None;
        };
        let changes = self.open.rows().changes();
        let start = change.current.start;
        let number = changes
            .binary_search_by_key(&start, |change| change.current.start)
            .ok()?;
        (changes[number] == *change).then_some(number)
    }

    /// How many changes start above the line where the last one was put back, if that
    /// was the last thing done.
    fn above_put_back(&self) -> Option<usize> {
        if self.stepped != Some(Stepped::Back) {
            return None;
        }
        let line = self.open.text().line_of(self.open.selection().head);
        let changes = self.open.rows().changes();
        Some(changes.partition_point(|change| change.current.start < line))
    }

    /// The cursor goes elsewhere, or somebody types, so a step no longer goes from
    /// where a change was put back.
    pub(super) fn leave_put_back(&mut self) {
        self.stepped.take_if(|stepped| *stepped == Stepped::Back);
    }

    /// The row the reader is taken to read.
    fn row_read(&self) -> usize {
        match self.line_read() {
            Some(line) => line.part.row,
            None => self.open.place().at(&self.walk()).0,
        }
    }

    /// The screen line the reader is taken to read, or the last one above it.
    /// `None` where none is in sight, as in a pane that is hardly there.
    pub(super) fn line_read(&self) -> Option<Shown> {
        self.sight().at(READ_AT * self.heights().view).cloned()
    }
}
