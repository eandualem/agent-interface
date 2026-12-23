//! Where the reader is in a file.
//!
//! The place is a line and how far into its row the view starts, not a
//! distance from the top. So lines put in above do not move the reader, if
//! every edit is given to [`Place::follow`], and no precision is lost far down
//! in a long file.

use crate::{
    rows::{Mode, Row, Rows},
    text::{Edited, Fate},
};

/// A line of one of the two texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    Current {
        line: usize,
        /// The same line in the base text, if it is there too.
        base: Option<usize>,
    },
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

/// The top of a view. What it says is only read through [`Place::at`] and
/// [`Place::scrolled`], which hold it to the rows and the view there are now:
/// a text can get shorter and a view higher while nobody scrolls.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    /// The line on the row at the top, the first one hidden there for a fold.
    /// `None` until the first scroll: the first row, whatever stands on it.
    line: Option<Line>,
    /// The pixels of that row above the edge.
    above: f64,
}

/// Less of a row than anyone can see, in pixels. The steps of a wheel add up
/// with a rounding error, and a row flush to the eye is not to be brought in.
const FLUSH: f64 = 0.01;

impl Place {
    /// The row at the top, and the pixels of it above the edge.
    pub fn at(&self, rows: &Rows, heights: Heights) -> (usize, f64) {
        split(self.top(rows, heights), heights)
    }

    /// Scroll by `pixels`, down if positive, but not past an end. Every step
    /// of a wheel is to be given as it comes: at an end, what goes too far is
    /// gone, so a turn back moves at once.
    ///
    /// A step that moves nothing leaves the place as it is. A program that
    /// writes a file in two steps makes it short for a moment, and a trackpad
    /// that still glides then must not cost the reader their line.
    pub fn scroll(&mut self, rows: &Rows, heights: Heights, pixels: f64) {
        let top = self.top(rows, heights);
        let to = (top + pixels).clamp(0.0, most(rows, heights));
        if to != top {
            self.set(rows, heights, to);
        }
    }

    /// Bring a row into sight, a third down the view, unless all of it is.
    pub fn show(&mut self, rows: &Rows, heights: Heights, row: usize) {
        let (row, top) = (row as f64 * heights.row, self.top(rows, heights));
        let hidden = (top - row).max(row + heights.row - top - heights.view);
        if hidden > FLUSH {
            self.set(rows, heights, row - heights.view / 3.0);
        }
    }

    /// The pixels above the view, and how many there can be: for the thumb.
    pub fn scrolled(&self, rows: &Rows, heights: Heights) -> (f64, f64) {
        (self.top(rows, heights), most(rows, heights))
    }

    fn top(&self, rows: &Rows, heights: Heights) -> f64 {
        self.raw(rows, heights).min(most(rows, heights))
    }

    /// Where the place is, also past the end of a text that got shorter. An
    /// `f64` holds every row of any file to far less than a pixel.
    fn raw(&self, rows: &Rows, heights: Heights) -> f64 {
        let row = match self.line {
            None => 0,
            Some(Line::Current { line, .. }) => rows.row_of(line),
            Some(Line::Base(line)) => rows.row_of_base(line),
        };
        row as f64 * heights.row + self.above
    }

    /// Start the view `top` pixels down, or as near to it as there is text.
    pub fn set(&mut self, rows: &Rows, heights: Heights, top: f64) {
        let top = top.clamp(0.0, most(rows, heights));
        let (row, above) = split(top, heights);
        self.above = above;
        self.line = line_on(rows, row);
    }

    /// Take the line now at the top as the place, also where the first row was
    /// never left. What an agent then puts in above does not push it away.
    pub fn hold(&mut self, rows: &Rows) {
        self.line = self.line.or_else(|| line_on(rows, 0));
    }

    /// Take what is in sight as the place. In a text that got shorter that is
    /// not the place as it was, and someone who clicks or types there means
    /// what they see.
    pub fn settle(&mut self, rows: &Rows, heights: Heights) {
        let top = self.top(rows, heights);
        if top < self.raw(rows, heights) {
            self.set(rows, heights, top);
        }
    }

    /// Find the line at the top in the base text, after a new comparison.
    pub fn find_in_base(&mut self, rows: &Rows) {
        if let Some(Line::Current { line, base }) = &mut self.line {
            *base = rows.in_base(*line);
        }
    }

    /// Stay at the same line after an edit of the text it was held in.
    pub fn follow(&mut self, mode: Mode, edited: &Edited) {
        let Some(Line::Current { line, base }) = self.line else {
            return;
        };
        self.line = Some(match (edited.fate(line), base) {
            // It is still there to be read, as a line taken out.
            (Fate::Gone, Some(base)) if mode == Mode::Changed => Line::Base(base),
            (fate, base) => Line::Current {
                line: edited.line(line),
                base: base.filter(|_| fate == Fate::Same),
            },
        });
    }
}

fn line_on(rows: &Rows, row: usize) -> Option<Line> {
    Some(match rows.row(row)? {
        Row::Same { base, current } => Line::Current {
            line: current,
            base: Some(base),
        },
        Row::Added { current, .. } => Line::Current {
            line: current,
            base: None,
        },
        Row::Fold(lines) => Line::Current {
            line: lines.start,
            base: None,
        },
        Row::Removed { base, .. } => Line::Base(base),
    })
}

/// The row a distance from the top falls on, and how far into it.
fn split(top: f64, heights: Heights) -> (usize, f64) {
    let row = (top / heights.row) as usize;
    (row, top - row as f64 * heights.row)
}

fn most(rows: &Rows, heights: Heights) -> f64 {
    (rows.count_rows() as f64 * heights.row - heights.view).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rows::Hunk, text::Text};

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
        let (top, _) = place.scrolled(&rows, HEIGHTS);
        assert!((top - 199_000_100.0).abs() < 0.001, "{top}");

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
            assert_eq!(place.at(&rows, HEIGHTS), (0, 0.0));
        }
    }

    #[test]
    fn a_file_opens_at_its_first_row_also_where_that_was_taken_out() {
        for (current, lines) in [(0..0, 50), (0..0, 0)] {
            let base = 0..2;
            let rows = Rows::new(Mode::Changed, vec![Hunk { base, current }], lines);
            let (row, above) = Place::default().at(&rows, HEIGHTS);
            assert_eq!(above, 0.0);
            assert_eq!(rows.row(row), Some(Row::Removed { change: 0, base: 0 }));
        }
    }

    #[test]
    fn a_shorter_text_or_a_higher_view_leaves_no_empty_space() {
        let mut place = Place::default();
        place.scroll(&whole(100), HEIGHTS, 1e9);
        assert_eq!(place.scrolled(&whole(100), HEIGHTS), (1800.0, 1800.0));

        let shorter = whole(96);
        assert_eq!(place.scrolled(&shorter, HEIGHTS), (1720.0, 1720.0));
        assert_eq!(place.at(&shorter, HEIGHTS), (86, 0.0));
        let higher = Heights {
            view: 400.0,
            ..HEIGHTS
        };
        assert_eq!(place.at(&whole(100), higher), (80, 0.0));
        // The first step moves by itself alone.
        place.scroll(&shorter, HEIGHTS, -20.0);
        assert_eq!(place.at(&shorter, HEIGHTS), (85, 0.0));
    }

    #[test]
    fn a_step_that_moves_nothing_in_a_short_text_keeps_the_place() {
        let long = whole(200_000);
        let mut place = Place::default();
        place.set(&long, HEIGHTS, 3_990_007.75);
        for (lines, step) in [(3, 0.0), (3, 1.0), (3, -1.0), (96, 1.0), (96, 0.0)] {
            place.scroll(&whole(lines), HEIGHTS, step);
            let (top, _) = place.scrolled(&long, HEIGHTS);
            assert_eq!(top, 3_990_007.75, "{step} in {lines} lines");
        }
        // One that moves counts from what is in sight.
        place.scroll(&whole(96), HEIGHTS, -1.0);
        assert_eq!(place.scrolled(&long, HEIGHTS).0, 1719.0);
    }

    #[test]
    fn a_row_out_of_sight_is_brought_in_and_one_in_sight_moves_nothing() {
        let rows = whole(100);
        let mut place = Place::default();
        place.show(&rows, HEIGHTS, 9);
        assert_eq!(place, Place::default());
        place.show(&rows, HEIGHTS, 50);
        assert_eq!(place.at(&rows, HEIGHTS).0, 46);
        let before = place;
        place.show(&rows, HEIGHTS, 50);
        assert_eq!(place, before);
        place.show(&rows, HEIGHTS, 99);
        assert_eq!(place.at(&rows, HEIGHTS), (90, 0.0));
    }

    #[test]
    fn a_row_flush_with_the_edge_counts_as_in_sight() {
        let rows = whole(200_000);
        let mut place = Place::default();
        place.set(&rows, HEIGHTS, 3_990_000.0);
        for _ in 0..200 {
            place.scroll(&rows, HEIGHTS, 0.1);
        }
        let before = place;
        place.show(&rows, HEIGHTS, 199_501);
        place.show(&rows, HEIGHTS, 199_510);
        assert_eq!(place, before);
        place.show(&rows, HEIGHTS, 199_500);
        assert_ne!(place, before);
    }

    /// Ten numbered lines, of which line 4 was changed.
    fn ten(mode: Mode) -> (Text, Rows) {
        let text: String = (0..10).map(|n| format!("line {n}\n")).collect();
        let (base, current) = (4..5, 4..5);
        let rows = Rows::new(mode, vec![Hunk { base, current }], 10);
        (Text::new(&text), rows)
    }

    /// A view of two rows, so that any row of the ten can be at the top.
    const SMALL: Heights = Heights {
        row: 20.0,
        view: 40.0,
    };

    #[test]
    fn the_line_at_the_top_stays_when_lines_are_put_in_above_it() {
        for mode in [Mode::Changed, Mode::Whole] {
            for never_scrolled in [true, false] {
                let (mut text, mut rows) = ten(mode);
                let mut place = Place::default();
                if !never_scrolled {
                    let top = rows.row_of(6) as f64 * 20.0 + 7.5;
                    place.set(&rows, SMALL, top);
                }
                let (row, above) = place.at(&rows, SMALL);
                let Some(Row::Same { current: line, .. }) = rows.row(row) else {
                    panic!("a line both have");
                };

                let edited = text.edit(&[(0..0, "x\ny\nz\n")]);
                place.hold(&rows);
                place.follow(mode, &edited);
                let put_in = Hunk {
                    base: 0..0,
                    current: 0..3,
                };
                rows.replace(0..0, vec![put_in], 3);
                let (row, still) = place.at(&rows, SMALL);
                assert_eq!(still, above);
                let now = Some(Row::Same {
                    base: line,
                    current: line + 3,
                });
                assert_eq!(rows.row(row), now, "{mode:?}, {never_scrolled}");
            }
        }
    }

    #[test]
    fn a_line_that_was_taken_out_stays_at_the_top_under_an_edit() {
        let (mut text, mut rows) = ten(Mode::Changed);
        let mut place = Place::default();
        let removed = rows.row_of_removed(4).unwrap();
        place.set(&rows, SMALL, removed as f64 * 20.0 + 10.0);
        // Also when the line put in for it is typed in.
        let at = text.start_of(4);
        let edited = text.edit(&[(0..0, "x\n"), (at..at + 1, "L")]);
        place.follow(Mode::Changed, &edited);
        let put_in = Hunk {
            base: 0..0,
            current: 0..1,
        };
        rows.replace(0..0, vec![put_in], 1);
        let (row, above) = place.at(&rows, SMALL);
        assert_eq!(above, 10.0);
        assert_eq!(rows.row(row), Some(Row::Removed { change: 1, base: 4 }));
        // Without the lines taken out, it stands where they were.
        rows.set_mode(Mode::Whole);
        assert_eq!(place.at(&rows, SMALL).0, 5);
    }

    #[test]
    fn a_line_taken_from_under_the_reader() {
        // Lines 6 to 8 go, with line 7 at the top.
        let gone = Hunk {
            base: 6..9,
            current: 6..6,
        };
        for (mode, wanted) in [
            // It stays as a line taken out.
            (Mode::Changed, Row::Removed { change: 1, base: 7 }),
            // The line that follows takes its place.
            (
                Mode::Whole,
                Row::Same {
                    base: 9,
                    current: 6,
                },
            ),
        ] {
            let (mut text, mut rows) = ten(mode);
            let heights = Heights {
                view: 20.0,
                ..SMALL
            };
            let mut place = Place::default();
            place.set(&rows, heights, rows.row_of(7) as f64 * 20.0);
            let edited = text.edit(&[(text.start_of(6)..text.start_of(9), "")]);
            place.follow(mode, &edited);
            rows.replace(1..1, vec![gone.clone()], -3);
            assert_eq!(rows.row(place.at(&rows, heights).0), Some(wanted));
        }
    }

    #[test]
    fn typing_in_the_line_at_the_top_leaves_it_there() {
        let (mut text, mut rows) = ten(Mode::Changed);
        let mut place = Place::default();
        place.set(&rows, SMALL, rows.row_of(7) as f64 * 20.0);
        let edited = text.edit(&[(text.line(7).end..text.line(7).end, "!")]);
        place.follow(Mode::Changed, &edited);
        let typed = Hunk {
            base: 7..8,
            current: 7..8,
        };
        rows.replace(1..1, vec![typed], 0);
        let top = rows.row(place.at(&rows, SMALL).0);
        assert_eq!(
            top,
            Some(Row::Added {
                change: 1,
                current: 7
            })
        );
    }
}
