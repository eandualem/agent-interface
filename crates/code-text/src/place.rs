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
    /// Of a row with a line on it.
    pub row: f64,
    /// Of the row of a fold.
    pub fold: f64,
    /// Of the space above the first row.
    pub head: f64,
    /// Of what the view shows below the last row and scrolls with the text.
    pub below: f64,
    /// Of the space below all that. A text that fits in the view does not
    /// scroll for its sake, and one that is a little higher only gets as much
    /// of it: so no text jumps when it grows out of the view.
    pub foot: f64,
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
    /// The pixels of that row above the edge. Less than 0 where some of the
    /// space above the first row is in sight.
    above: f64,
}

/// Less of a row than anyone can see, in pixels. The steps of a wheel add up
/// with a rounding error, and a row flush to the eye is not to be brought in.
const FLUSH: f64 = 0.01;

impl Place {
    /// The row at the top, and the pixels of it above the edge. Less than 0
    /// where the space above the first row is in sight.
    pub fn at(&self, rows: &Rows, heights: Heights) -> (usize, f64) {
        split(rows, heights, self.top(rows, heights))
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
        let (start, end) = (top_of(rows, heights, row), top_of(rows, heights, row + 1));
        let top = self.top(rows, heights);
        let hidden = (top - start).max(end - top - heights.view);
        if hidden > FLUSH {
            self.set(rows, heights, start - heights.view / 3.0);
        }
    }

    /// The pixels above the view, and how many there can be: for the thumb.
    pub fn scrolled(&self, rows: &Rows, heights: Heights) -> (f64, f64) {
        (self.top(rows, heights), most(rows, heights))
    }

    /// Whether any of a row is in the view.
    pub fn sees(&self, rows: &Rows, heights: Heights, row: usize) -> bool {
        let (start, end) = (top_of(rows, heights, row), top_of(rows, heights, row + 1));
        let top = self.top(rows, heights);
        end > top && start < top + heights.view
    }

    /// An `f64` holds every row of any file to far less than a pixel.
    fn top(&self, rows: &Rows, heights: Heights) -> f64 {
        let row = match self.line {
            None => return 0.0,
            Some(Line::Current { line, .. }) => rows.row_of(line),
            Some(Line::Base(line)) => rows.row_of_base(line),
        };
        (top_of(rows, heights, row) + self.above).min(most(rows, heights))
    }

    /// Start the view `top` pixels down, or as near to it as there is text.
    pub fn set(&mut self, rows: &Rows, heights: Heights, top: f64) {
        let top = top.clamp(0.0, most(rows, heights));
        let (row, above) = split(rows, heights, top);
        self.above = above;
        self.line = line_on(rows, row);
    }

    /// Take the line now at the top as the place, also where the first row was
    /// never left. What an agent then puts in above does not push it away.
    pub fn hold(&mut self, rows: &Rows, heights: Heights) {
        if self.line.is_none() {
            self.set(rows, heights, 0.0);
        }
    }

    /// Take what is in sight as the place. In a text that got shorter, or
    /// where a line taken out is no longer shown, that is not the place as it
    /// was, and someone who clicks or types there means what they see.
    pub fn settle(&mut self, rows: &Rows, heights: Heights) {
        if self.line.is_some() {
            self.set(rows, heights, self.top(rows, heights));
        }
    }

    /// Find the line at the top in the base text, after a new comparison.
    pub fn find_in_base(&mut self, rows: &Rows) {
        if let Some(Line::Current { line, base }) = &mut self.line {
            *base = rows.in_base(*line);
        }
    }

    /// Stay at the same line when another base text takes the place of the one
    /// `rows` were counted from. One that was taken out and is not in the new
    /// base either is gone: then stay at what stands in its place.
    pub fn follow_base(&mut self, rows: &Rows, edited: &Edited) {
        if let Some(Line::Base(line)) = self.line {
            self.line = Some(match edited.fate(line) {
                Fate::Same => Line::Base(edited.line(line)),
                Fate::Changed | Fate::Gone => Line::Current {
                    line: rows.in_current(line),
                    base: None,
                },
            });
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

/// The pixels above a row, or above the foot for the row after the last.
pub fn top_of(rows: &Rows, heights: Heights, row: usize) -> f64 {
    let folds = rows.folds_above(row) as f64;
    heights.head + row as f64 * heights.row + folds * (heights.fold - heights.row)
}

/// The row a distance from the top falls on, and how far into it.
fn split(rows: &Rows, heights: Heights, top: f64) -> (usize, f64) {
    let (mut row, mut below) = (0, rows.count_rows().max(1));
    while below - row > 1 {
        let middle = row.midpoint(below);
        if top_of(rows, heights, middle) <= top {
            row = middle;
        } else {
            below = middle;
        }
    }
    (row, top - top_of(rows, heights, row))
}

fn most(rows: &Rows, heights: Heights) -> f64 {
    let end = top_of(rows, heights, rows.count_rows()) + heights.below;
    let over = (end - heights.view).max(0.0);
    over + over.min(heights.foot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rows::Hunk, text::Text};

    const HEIGHTS: Heights = Heights {
        row: 20.0,
        fold: 20.0,
        head: 0.0,
        below: 0.0,
        foot: 0.0,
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
        view: 40.0,
        ..HEIGHTS
    };

    /// Folds higher than lines, and space above and below.
    const SPACED: Heights = Heights {
        fold: 28.0,
        head: 4.0,
        foot: 60.0,
        ..HEIGHTS
    };

    #[test]
    fn folds_and_the_space_around_count_as_a_list_of_heights_would() {
        let change = |line: usize| Hunk {
            base: line..line + 1,
            current: line..line + 1,
        };
        let changes: Vec<Hunk> = [20, 40, 60].into_iter().map(change).collect();
        // Closed, and one opened at the start, in the middle or at the end.
        for opened in [None, Some(0), Some(30), Some(99)] {
            for mode in [Mode::Changed, Mode::Whole] {
                let mut rows = Rows::new(mode, changes.clone(), 100);
                if let Some(line) = opened {
                    rows.open(line);
                }
                let mut tops = vec![4.0];
                for row in 0..rows.count_rows() {
                    let fold = matches!(rows.row(row), Some(Row::Fold(_)));
                    tops.push(tops[row] + if fold { 28.0 } else { 20.0 });
                }
                let end = tops.pop().unwrap();
                let (_, most) = Place::default().scrolled(&rows, SPACED);
                assert_eq!(most, end - 200.0 + 60.0);
                let mut top = 0.0;
                while top <= most {
                    let mut place = Place::default();
                    place.set(&rows, SPACED, top);
                    let row = tops.iter().rposition(|start| *start <= top).unwrap_or(0);
                    assert_eq!(place.at(&rows, SPACED), (row, top - tops[row]));
                    assert_eq!(place.scrolled(&rows, SPACED).0, top);
                    top += 6.5;
                }
            }
        }
    }

    #[test]
    fn a_text_that_grows_out_of_the_view_does_not_jump() {
        let most = |lines| Place::default().scrolled(&whole(lines), SPACED).1;
        assert_eq!(most(9), 0.0, "184 of 200");
        for lines in 9..30 {
            let more = most(lines + 1) - most(lines);
            assert!((0.0..=40.0).contains(&more), "{more} at {lines}");
        }
        assert_eq!(most(100), 4.0 + 2000.0 + 60.0 - 200.0);
    }

    #[test]
    fn a_fold_that_opens_above_moves_nothing_in_sight() {
        let change = Hunk {
            base: 50..51,
            current: 50..51,
        };
        let mut rows = Rows::new(Mode::Changed, vec![change], 200);
        rows.open(100);
        let mut place = Place::default();
        place.set(&rows, SPACED, 400.0);
        let (row, above) = place.at(&rows, SPACED);
        let line = rows.row(row);
        assert!(rows.open(10));
        let (now, still) = place.at(&rows, SPACED);
        assert_eq!((rows.row(now), still), (line, above));
        assert!(now > row);
    }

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
                place.hold(&rows, SMALL);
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
