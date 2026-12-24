//! From the changes alone to the whole file, and back.

use agent_interface_code_text::{
    place::Place,
    rows::{Mode, Row, Rows},
};
use gpui::Context;

use super::Surface;

/// The last switch, to be taken back as it was if nobody moved since. Else a
/// line that lies in a fold for a moment would be lost to the first one there.
pub(super) struct Switched {
    before: Place,
    /// Of the text.
    version: u64,
}

/// What the reader reads.
enum Read {
    Change(usize),
    /// A line taken out. The whole file shows another in its place, which is
    /// then read from its start.
    Removed(usize),
    /// A line of the current text, and the byte its screen line starts at.
    Line(usize, usize),
}

impl Read {
    /// The row it is on, and the byte of its screen line.
    fn place(&self, rows: &Rows) -> (usize, usize) {
        match *self {
            Self::Change(change) => (rows.row_of_change(change).unwrap_or(0), 0),
            Self::Removed(line) => (rows.row_of_base(line), 0),
            Self::Line(line, byte) => (rows.row_of(line), byte),
        }
    }
}

impl Surface {
    pub(in super::super) fn mode(&self) -> Mode {
        self.open.mode()
    }

    /// Show only what changed, or the whole file. What the reader reads stays
    /// at its height, as far as the ends of the file let it. Before the first
    /// comparison every line is shown, and this says what comes after it.
    pub(in super::super) fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if let Some(to_come) = self.jobs.mode_to_come() {
            // Else that one would undo this switch.
            *to_come = mode;
            return;
        }
        if mode == self.mode() {
            return;
        }
        if !self.can_step() {
            self.change(cx, |open, _| open.set_mode(mode));
            return;
        }
        let (before, version) = (*self.open.place(), self.open.text().version());
        let back = self.switched.take().filter(|last| last.version == version);
        let (read, height) = self.read();

        self.change(cx, |open, _| open.set_mode(mode));
        // The space below the last row is another one now.
        let ((row, byte), heights) = (read.place(self.open.rows()), self.heights());
        match back {
            Some(last) => self.open.scroll_back(heights, last.before),
            None => self.open.scroll_to(heights, row, byte, height),
        }
        self.switched = Some(Switched { before, version });
    }

    /// The change last gone to while its start is in sight, else the screen
    /// line where the reader is taken to read, and how far down the view it is.
    fn read(&self) -> (Read, f64) {
        let sight = self.sight();
        let stepped = self.stepped_to().and_then(|change| {
            let row = self.open.rows().row_of_change(change)?;
            let mut lines = sight.lines.iter();
            let start = lines.find(|line| line.part.row == row && line.starts_line())?;
            Some((Read::Change(change), start.top))
        });
        stepped.unwrap_or_else(|| {
            let Some(line) = self.line_read() else {
                // The view is above the first row.
                let (_, above) = self.open.place().at(&self.walk());
                return (Read::Line(0, 0), -above);
            };
            let read = match line.on {
                Row::Removed { base, .. } => Read::Removed(base),
                Row::Same { current, .. } | Row::Added { current, .. } => {
                    Read::Line(current, line.part.bytes.start)
                }
                Row::Fold(hidden) => Read::Line(hidden.start, 0),
            };
            (read, line.top)
        })
    }
}
