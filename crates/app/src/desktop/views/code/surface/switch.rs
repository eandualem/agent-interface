//! From the changes alone to the whole file, and back.

use agent_interface_code_text::{
    place::{Place, top_of},
    rows::{Mode, Row, Rows},
};
use gpui::Context;

use super::{Surface, lines::Side};

/// The last switch, to be taken back as it was if nobody moved since. Else a
/// line that lies in a fold for a moment would be lost to the first one there.
pub(super) struct Switched {
    before: Place,
    after: Place,
    /// Of the text.
    version: u64,
}

/// What the reader reads.
enum Read {
    Change(usize),
    Line(Side, usize),
}

impl Read {
    fn row(&self, rows: &Rows) -> usize {
        match *self {
            Self::Change(change) => rows.row_of_change(change).unwrap_or(0),
            Self::Line(Side::Base, line) => rows.row_of_base(line),
            Self::Line(Side::Current, line) => rows.row_of(line),
        }
    }
}

impl Surface {
    pub(super) fn mode(&self) -> Mode {
        self.open.mode()
    }

    /// Show only what changed, or the whole file. What the reader reads stays
    /// at its height, as far as the ends of the file let it. Before the first
    /// comparison every line is shown, and this says what comes after it.
    pub(super) fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if mode == self.mode() {
            return;
        }
        if !self.can_step() {
            self.change(cx, |open, _| open.set_mode(mode));
            return;
        }
        let (before, version) = (*self.open.place(), self.open.text().version());
        let back = self.switched.take();
        let back = back.filter(|last| last.after == before && last.version == version);
        let (read, rows, heights) = (self.read(), self.open.rows(), self.heights());
        let height = top_of(rows, heights, read.row(rows)) - before.scrolled(rows, heights).0;

        self.change(cx, |open, _| open.set_mode(mode));
        // The space below the last row is another one now.
        let (rows, heights) = (self.open.rows(), self.heights());
        let top = match back {
            Some(last) => last.before.scrolled(rows, heights).0,
            None => top_of(rows, heights, read.row(rows)) - height,
        };
        self.open.scroll_to(heights, top);
        self.switched = Some(Switched {
            before,
            after: *self.open.place(),
            version,
        });
    }

    /// The change last gone to while it is in sight, else the line where the
    /// reader is taken to read.
    fn read(&self) -> Read {
        let (rows, heights) = (self.open.rows(), self.heights());
        let stepped = self.stepped_to().filter(|change| {
            let row = rows.row_of_change(*change);
            row.is_some_and(|row| self.open.place().sees(rows, heights, row))
        });
        if let Some(change) = stepped {
            return Read::Change(change);
        }
        match rows.row(self.row_read()) {
            Some(Row::Removed { base, .. }) => Read::Line(Side::Base, base),
            Some(Row::Same { current, .. } | Row::Added { current, .. }) => {
                Read::Line(Side::Current, current)
            }
            Some(Row::Fold(hidden)) => Read::Line(Side::Current, hidden.start),
            None => Read::Line(Side::Current, 0),
        }
    }
}
