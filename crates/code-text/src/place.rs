//! Where the reader is in a file.
//!
//! The place is a line and how far into its row the view starts, not a
//! distance from the top. So lines put in above do not move the reader, and
//! no precision is lost far down in a long file.

use crate::rows::{Row, Rows};

/// A line of one of the two texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// Of the current text.
    Current(usize),
    /// Of the base text, for one that was taken out.
    Base(usize),
}

/// The heights a view works with, in pixels.
#[derive(Clone, Copy, Debug)]
pub struct Heights {
    /// Of one row.
    pub row: f64,
    /// Of the view.
    pub view: f64,
}

/// The row at the top of a view, and how far of it is above the edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// The line on that row; the first one hidden there, for a fold.
    pub line: Line,
    /// The pixels of the row above the edge.
    pub above: f64,
}

impl Default for Place {
    fn default() -> Self {
        Self {
            line: Line::Current(0),
            above: 0.0,
        }
    }
}

impl Place {
    /// The row at the top.
    pub fn row(&self, rows: &Rows) -> usize {
        match self.line {
            Line::Current(line) => rows.row_of(line),
            Line::Base(line) => rows.row_of_base(line),
        }
    }

    /// Scroll by `pixels`, down if positive, but not past an end. Every step
    /// of a wheel is to be given as it comes: at an end, what goes too far is
    /// gone, so a turn back moves at once.
    pub fn scroll(&mut self, rows: &Rows, heights: Heights, pixels: f64) {
        self.set(rows, heights, self.top(rows, heights) + pixels);
    }

    /// Bring a row into sight, a third down the view, unless all of it is.
    pub fn show(&mut self, rows: &Rows, heights: Heights, row: usize) {
        let (row, top) = (row as f64 * heights.row, self.top(rows, heights));
        if row < top || row + heights.row > top + heights.view {
            self.set(rows, heights, row - heights.view / 3.0);
        }
    }

    /// The pixels above the view, and how many there can be: for the thumb.
    pub fn scrolled(&self, rows: &Rows, heights: Heights) -> (f64, f64) {
        (self.top(rows, heights), most(rows, heights))
    }

    /// An `f64` holds every row of any file to far less than a pixel.
    fn top(&self, rows: &Rows, heights: Heights) -> f64 {
        self.row(rows) as f64 * heights.row + self.above
    }

    /// Start the view `top` pixels down, or as near to it as there is text.
    pub fn set(&mut self, rows: &Rows, heights: Heights, top: f64) {
        let top = top.clamp(0.0, most(rows, heights));
        let row = (top / heights.row) as usize;
        self.above = top - row as f64 * heights.row;
        self.line = match rows.row(row) {
            Some(Row::Same { current, .. } | Row::Added { current, .. }) => Line::Current(current),
            Some(Row::Fold(lines)) => Line::Current(lines.start),
            Some(Row::Removed { base, .. }) => Line::Base(base),
            None => Line::Current(0),
        };
    }
}

fn most(rows: &Rows, heights: Heights) -> f64 {
    (rows.count_rows() as f64 * heights.row - heights.view).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rows::{Hunk, Mode};

    const HEIGHTS: Heights = Heights {
        row: 20.0,
        view: 200.0,
    };

    fn whole(lines: usize) -> Rows {
        Rows::new(Mode::Whole, Vec::new(), lines)
    }

    #[test]
    fn small_steps_add_up_far_down_and_a_turn_at_the_end_counts_at_once() {
        let rows = whole(10_000_000);
        let mut place = Place::default();
        place.set(&rows, HEIGHTS, 199_000_000.0);
        for _ in 0..1000 {
            place.scroll(&rows, HEIGHTS, 0.1);
        }
        assert_eq!(place.row(&rows), 9_950_005);
        assert!(place.above < 0.001 || place.above > 19.999, "{place:?}");

        place.scroll(&rows, HEIGHTS, 1e12);
        let (top, most) = place.scrolled(&rows, HEIGHTS);
        assert_eq!(top, most);
        place.scroll(&rows, HEIGHTS, -20.0);
        assert_eq!(place.scrolled(&rows, HEIGHTS).0, most - 20.0);
    }

    #[test]
    fn a_text_shorter_than_the_view_does_not_scroll() {
        for lines in [0, 3] {
            let rows = whole(lines);
            let mut place = Place::default();
            place.scroll(&rows, HEIGHTS, 50.0);
            assert_eq!(place, Place::default());
        }
    }

    #[test]
    fn a_row_out_of_sight_is_brought_in_and_one_in_sight_moves_nothing() {
        let rows = whole(100);
        let mut place = Place::default();
        place.show(&rows, HEIGHTS, 9);
        assert_eq!(place, Place::default());
        place.show(&rows, HEIGHTS, 50);
        assert!((44..=47).contains(&place.row(&rows)), "{place:?}");
        let before = place;
        place.show(&rows, HEIGHTS, 50);
        assert_eq!(place, before);
        place.show(&rows, HEIGHTS, 99);
        assert_eq!(place.row(&rows), 90);
    }

    #[test]
    fn a_change_above_leaves_the_reader_at_the_same_line() {
        let changes = vec![Hunk {
            base: 50..53,
            current: 50..51,
        }];
        let mut rows = Rows::new(Mode::Changed, changes, 100);
        let mut place = Place::default();
        // A line that was taken out, half above the edge.
        let removed = rows.row_of_base(51);
        let heights = Heights {
            view: 40.0,
            ..HEIGHTS
        };
        place.set(&rows, heights, removed as f64 * 20.0 + 10.0);
        assert_eq!((place.line, place.above), (Line::Base(51), 10.0));

        let put_in = Hunk {
            base: 10..10,
            current: 10..15,
        };
        rows.replace(0..0, vec![put_in], 5);
        let now = place.row(&rows);
        assert_ne!(now, removed);
        assert_eq!(
            rows.row(now),
            Some(Row::Removed {
                change: 1,
                base: 51
            })
        );

        // Without the lines taken out, it stands where they were.
        rows.set_mode(Mode::Whole);
        assert_eq!(place.row(&rows), 55);
    }
}
