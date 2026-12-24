//! Where the reader is in a file.
//!
//! The place is a line, a byte in it and how far into the screen line of that
//! byte the view starts, not a distance from the top. So lines put in above do
//! not move the reader, if every edit is given to [`Place::follow`], nor does a
//! line that is broken elsewhere, and no precision is lost far down in a long
//! file.

use crate::{
    rows::{Mode, Row, Rows},
    text::{Edited, Fate, Keeps},
    walk::{self, Part, Spot, Walk},
    wraps::Side,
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
#[derive(Clone, Copy, Debug, PartialEq)]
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
    /// Where in that line its screen line at the top starts.
    byte: usize,
    /// The pixels of that screen line above the edge. Less than 0 where some
    /// of the space above the first row is in sight.
    above: f64,
}

/// Less of a row than anyone can see, in pixels. The steps of a wheel add up
/// with a rounding error, and a row flush to the eye is not to be brought in.
const FLUSH: f64 = 0.01;

impl Heights {
    /// Whether all of a screen line is in the view, by where that starts below
    /// the edge and how high it is.
    pub fn shows_all(&self, top: f64, height: f64) -> bool {
        top >= -FLUSH && top + height <= self.view + FLUSH
    }
}

impl Place {
    /// The row at the top, and the pixels of it above the edge. Less than 0
    /// where the space above the first row is in sight.
    pub fn at(&self, walk: &Walk) -> (usize, f64) {
        self.spot(walk)
            .map_or((0, -walk.heights.head), |spot| (spot.part.row, spot.above))
    }

    /// Scroll by `pixels`, down if positive, but not past an end. Every step
    /// of a wheel is to be given as it comes: at an end, what goes too far is
    /// gone, so a turn back moves at once.
    ///
    /// A step that moves nothing leaves the place as it is. A program that
    /// writes a file in two steps makes it short for a moment, and a trackpad
    /// that still glides then must not cost the reader their line.
    pub fn scroll(&mut self, walk: &Walk, pixels: f64) {
        let Some(from) = self.spot(walk) else {
            return;
        };
        let to = walk.scrolled(from.clone(), pixels);
        if to != from {
            self.stand(walk, Some(to));
        }
    }

    /// Bring a row into sight, a third down the view, unless all of it is. Of a
    /// line that is broken this is the first screen line.
    pub fn show(&mut self, walk: &Walk, row: usize) {
        self.show_part(walk, walk.part(row, 0, Side::After));
    }

    /// Bring a screen line into sight as [`Place::show`] does.
    pub(crate) fn show_part(&mut self, walk: &Walk, wanted: Part) {
        let heights = walk.heights;
        let is_in_sight = self
            .in_sight(walk)
            .any(|(part, _, top)| part == wanted && heights.shows_all(top, part.height));
        if !is_in_sight {
            self.put_part(walk, wanted, heights.view / 3.0);
        }
    }

    /// The pixels above the view, and how many there can be: for the thumb.
    ///
    /// Where lines are broken, this comes from the last count of their screen
    /// lines, so nothing but the thumb is to stand where it says. Whether the
    /// view is at an end is right in any case.
    pub fn scrolled(&self, walk: &Walk) -> (f64, f64) {
        let (rows, heights) = (walk.rows, walk.heights);
        if rows.is_wrapped() {
            return self.estimated(walk);
        }
        let most = most(rows, heights);
        let row = self.line.map(|line| line.row(rows));
        // An `f64` holds every row of any file to far less than a pixel.
        let top = row.map_or(0.0, |row| top_of(rows, heights, row) + self.above);
        (top.min(most), most)
    }

    /// The same by the last count, but at an end only where the text is.
    fn estimated(&self, walk: &Walk) -> (f64, f64) {
        let Some(spot) = self.spot(walk) else {
            return (0.0, 0.0);
        };
        let (rows, heights) = (walk.rows, walk.heights);
        let top_of = |row| top_of(rows, heights, row) + rows.more_above(row) as f64 * heights.row;
        let most = over(top_of(rows.count_rows()), heights);
        // No line is broken for this: its bytes say how far down it that is,
        // also within the screen line at the edge. One of few bytes is as high
        // as any, and by its pixels the next one would seem further up.
        let Spot { part, above } = &spot;
        let (row, line) = (part.row, walk.bytes(part.row));
        let top = if *above < 0.0 || line.is_empty() {
            top_of(row) + above
        } else {
            let into = part.bytes.len() as f64 * above / part.height;
            let share = ((part.bytes.start - line.start) as f64 + into) / line.len() as f64;
            top_of(row) + (top_of(row + 1) - top_of(row)) * share
        };
        match walk.last() == Some(spot) {
            // All of the text is in the view.
            true if top <= 0.0 => (0.0, 0.0),
            true => (most.max(top), most.max(top)),
            false => (top, most.max(top.next_up())),
        }
    }

    /// Whether any of a screen line is in the view.
    pub(crate) fn sees_part(&self, walk: &Walk, wanted: &Part) -> bool {
        self.in_sight(walk).any(|(part, ..)| part == *wanted)
    }

    /// Start the view so that a screen line begins `below` pixels under its
    /// edge, or as near to that as there is text.
    pub(crate) fn put_part(&mut self, walk: &Walk, part: Part, below: f64) {
        let has_rows = walk.rows.count_rows() > 0;
        let spot = has_rows.then(|| walk.scrolled(Spot { part, above: 0.0 }, -below));
        self.stand(walk, spot);
    }

    /// Take the line now at the top as the place, also where the first row was
    /// never left. What an agent then puts in above does not push it away.
    pub fn hold(&mut self, walk: &Walk) {
        if self.line.is_none() {
            self.stand(walk, walk.first());
        }
    }

    /// Take what is in sight as the place. In a text that got shorter, or
    /// where a line taken out is no longer shown, that is not the place as it
    /// was, and someone who clicks or types there means what they see.
    pub fn settle(&mut self, walk: &Walk) {
        if self.line.is_some() {
            self.stand(walk, self.spot(walk));
        }
    }

    /// The screen line at the top. `None` in a file without a row.
    pub(crate) fn spot(&self, walk: &Walk) -> Option<Spot> {
        let first = walk.first()?;
        let Some(line) = self.line else {
            return Some(first);
        };
        let row = line.row(walk.rows);
        // In a line that only stands in its place, the byte says nothing.
        let byte = if self.byte > 0 && line.is_on(walk.rows, row) {
            walk.bytes(row).start + self.byte
        } else {
            0
        };
        Some(walk.held(Spot {
            part: walk.part(row, byte, Side::After),
            above: self.above,
        }))
    }

    /// Start the view at a screen line. In a file without a row, there is
    /// none, and the first one that comes is at the top.
    fn stand(&mut self, walk: &Walk, spot: Option<Spot>) {
        let place = spot.and_then(|Spot { part, above }| {
            Some(Self {
                line: Some(line_on(walk.rows, part.row)?),
                byte: part.bytes.start - walk.bytes(part.row).start,
                above,
            })
        });
        *self = place.unwrap_or_default();
    }

    /// The screen lines any of which is in the view, the line each is a part
    /// of, and how far below the edge it starts. A cursor can stand below the
    /// last one, and what is there counts as a row.
    pub(crate) fn in_sight<'a>(
        &self,
        walk: &'a Walk,
    ) -> impl Iterator<Item = (Part, walk::Line<'a>, f64)> {
        let (spot, view) = (self.spot(walk), walk.heights.view);
        let mut top = spot.as_ref().map_or(walk.heights.head, |spot| -spot.above);
        let parts = spot.into_iter();
        let parts = parts.flat_map(move |spot| walk.down_with_lines(spot.part));
        let end = walk.rows.count_rows();
        let end = (walk.part(end, 0, Side::After), walk.line(end));
        parts.chain([end]).map_while(move |(part, line)| {
            let start = top;
            top += part.height;
            (start < view).then_some((part, line, start))
        })
    }

    /// Find the line at the top in the base text, after a new comparison.
    pub fn find_in_base(&mut self, rows: &Rows) {
        if let Some(Line::Current { line, base }) = &mut self.line {
            *base = rows.in_base(*line);
        }
    }

    /// Stay at the same line after an edit of the text it was held in, and in
    /// it at the same byte: what is put in before that goes above the view.
    pub fn follow(&mut self, mode: Mode, edited: &Edited) {
        let Some(Line::Current { line, base }) = self.line else {
            return;
        };
        let fate = edited.fate(line);
        if let (Fate::Gone, Some(base), Mode::Changed) = (fate, base, mode) {
            // It is still there to be read, as a line taken out.
            self.line = Some(Line::Base(base));
            return;
        }
        let line = if self.byte == 0 {
            edited.line(line)
        } else {
            let byte = edited.before().start_of(line) + self.byte;
            let byte = edited.follow(byte, Keeps::After);
            let line = edited.after().line_of(byte);
            self.byte = byte - edited.after().start_of(line);
            line
        };
        let base = base.filter(|_| fate == Fate::Same);
        self.line = Some(Line::Current { line, base });
    }
}

impl Line {
    /// The row it is on. Where it is not shown, the one in its place.
    fn row(self, rows: &Rows) -> usize {
        match self {
            Self::Current { line, .. } => rows.row_of(line),
            Self::Base(line) => rows.row_of_base(line),
        }
    }

    /// Whether that row shows it, or hides it in a fold.
    fn is_on(self, rows: &Rows, row: usize) -> bool {
        let Self::Base(line) = self else {
            return true;
        };
        let on = rows.row(row);
        matches!(on, Some(Row::Same { base, .. } | Row::Removed { base, .. }) if base == line)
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
pub(crate) fn split(rows: &Rows, heights: Heights, top: f64) -> (usize, f64) {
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

/// How many pixels there can be above the view, where no line is broken.
pub(crate) fn most(rows: &Rows, heights: Heights) -> f64 {
    over(top_of(rows, heights, rows.count_rows()), heights)
}

/// The same for rows that end some pixels from the top.
fn over(end: f64, heights: Heights) -> f64 {
    let over = (end + heights.below - heights.view).max(0.0);
    over + over.min(heights.foot)
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;
    use crate::{
        rows::Hunk,
        text::Text,
        wraps::{Room, Widths},
    };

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

    /// Where no line is broken, nobody asks what stands on them.
    fn walk(rows: &Rows, heights: Heights) -> Walk<'_> {
        static NOTHING: LazyLock<Text> = LazyLock::new(|| Text::new(""));
        Walk {
            rows,
            base: &NOTHING,
            text: &NOTHING,
            room: None,
            heights,
            end: None,
        }
    }

    /// Start the view some pixels from the top.
    fn set(place: &mut Place, walk: &Walk, top: f64) {
        place.put_part(walk, walk.part(0, 0, Side::After), walk.heights.head - top);
    }

    #[test]
    fn small_steps_add_up_far_down_and_a_turn_at_the_end_counts_at_once() {
        let rows = whole(10_000_000);
        let mut place = Place::default();
        set(&mut place, &walk(&rows, HEIGHTS), 199_000_000.0);
        for _ in 0..1000 {
            place.scroll(&walk(&rows, HEIGHTS), 0.1);
        }
        let (top, _) = place.scrolled(&walk(&rows, HEIGHTS));
        assert!((top - 199_000_100.0).abs() < 0.001, "{top}");

        place.scroll(&walk(&rows, HEIGHTS), 1e12);
        let (top, most) = place.scrolled(&walk(&rows, HEIGHTS));
        assert_eq!(top, most);
        place.scroll(&walk(&rows, HEIGHTS), -20.0);
        assert_eq!(place.scrolled(&walk(&rows, HEIGHTS)).0, most - 20.0);
    }

    #[test]
    fn a_text_shorter_than_the_view_does_not_scroll() {
        for lines in [0, 3] {
            let rows = whole(lines);
            let mut place = Place::default();
            place.scroll(&walk(&rows, HEIGHTS), 50.0);
            assert_eq!(place.at(&walk(&rows, HEIGHTS)), (0, 0.0));
        }
    }

    #[test]
    fn a_file_opens_at_its_first_row_also_where_that_was_taken_out() {
        for (current, lines) in [(0..0, 50), (0..0, 0)] {
            let base = 0..2;
            let rows = Rows::new(Mode::Changed, vec![Hunk { base, current }], lines);
            let (row, above) = Place::default().at(&walk(&rows, HEIGHTS));
            assert_eq!(above, 0.0);
            assert_eq!(rows.row(row), Some(Row::Removed { change: 0, base: 0 }));
        }
    }

    #[test]
    fn a_shorter_text_or_a_higher_view_leaves_no_empty_space() {
        let mut place = Place::default();
        place.scroll(&walk(&whole(100), HEIGHTS), 1e9);
        assert_eq!(
            place.scrolled(&walk(&whole(100), HEIGHTS)),
            (1800.0, 1800.0)
        );

        let shorter = whole(96);
        assert_eq!(place.scrolled(&walk(&shorter, HEIGHTS)), (1720.0, 1720.0));
        assert_eq!(place.at(&walk(&shorter, HEIGHTS)), (86, 0.0));
        let higher = Heights {
            view: 400.0,
            ..HEIGHTS
        };
        assert_eq!(place.at(&walk(&whole(100), higher)), (80, 0.0));
        // The first step moves by itself alone.
        place.scroll(&walk(&shorter, HEIGHTS), -20.0);
        assert_eq!(place.at(&walk(&shorter, HEIGHTS)), (85, 0.0));
    }

    #[test]
    fn a_step_that_moves_nothing_in_a_short_text_keeps_the_place() {
        let long = whole(200_000);
        let mut place = Place::default();
        set(&mut place, &walk(&long, HEIGHTS), 3_990_007.75);
        for (lines, step) in [(3, 0.0), (3, 1.0), (3, -1.0), (96, 1.0), (96, 0.0)] {
            place.scroll(&walk(&whole(lines), HEIGHTS), step);
            let (top, _) = place.scrolled(&walk(&long, HEIGHTS));
            assert_eq!(top, 3_990_007.75, "{step} in {lines} lines");
        }
        // One that moves counts from what is in sight.
        place.scroll(&walk(&whole(96), HEIGHTS), -1.0);
        assert_eq!(place.scrolled(&walk(&long, HEIGHTS)).0, 1719.0);
    }

    #[test]
    fn a_row_out_of_sight_is_brought_in_and_one_in_sight_moves_nothing() {
        let rows = whole(100);
        let mut place = Place::default();
        place.show(&walk(&rows, HEIGHTS), 9);
        assert_eq!(place, Place::default());
        place.show(&walk(&rows, HEIGHTS), 50);
        assert_eq!(place.at(&walk(&rows, HEIGHTS)).0, 46);
        let before = place;
        place.show(&walk(&rows, HEIGHTS), 50);
        assert_eq!(place, before);
        place.show(&walk(&rows, HEIGHTS), 99);
        assert_eq!(place.at(&walk(&rows, HEIGHTS)), (90, 0.0));
    }

    #[test]
    fn a_row_flush_with_the_edge_counts_as_in_sight() {
        let rows = whole(200_000);
        let mut place = Place::default();
        set(&mut place, &walk(&rows, HEIGHTS), 3_990_000.0);
        for _ in 0..200 {
            place.scroll(&walk(&rows, HEIGHTS), 0.1);
        }
        let before = place;
        place.show(&walk(&rows, HEIGHTS), 199_501);
        place.show(&walk(&rows, HEIGHTS), 199_510);
        assert_eq!(place, before);
        place.show(&walk(&rows, HEIGHTS), 199_500);
        assert_ne!(place, before);
    }

    #[test]
    fn the_place_below_the_last_line_counts_as_a_row() {
        // From 404 to 424, where a fold would reach to 432.
        let rows = whole(20);
        let walk = walk(&rows, SPACED);
        let mut place = Place::default();
        let below = walk.part(20, 0, Side::After);
        assert!(!place.sees_part(&walk, &below));
        set(&mut place, &walk, 224.0);
        let before = place;
        place.show(&walk, 20);
        assert_eq!(place, before);
        assert!(place.sees_part(&walk, &below));
        set(&mut place, &walk, 223.0);
        place.show(&walk, 20);
        assert_eq!(place.scrolled(&walk), (264.0, 264.0));

        let rows = whole(0);
        let walk = self::walk(&rows, SPACED);
        let first = walk.part(0, 0, Side::After);
        assert!(Place::default().sees_part(&walk, &first));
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
                let (_, most) = Place::default().scrolled(&walk(&rows, SPACED));
                assert_eq!(most, end - 200.0 + 60.0);
                let mut top = 0.0;
                while top <= most {
                    let mut place = Place::default();
                    set(&mut place, &walk(&rows, SPACED), top);
                    let row = tops.iter().rposition(|start| *start <= top).unwrap_or(0);
                    assert_eq!(place.at(&walk(&rows, SPACED)), (row, top - tops[row]));
                    assert_eq!(place.scrolled(&walk(&rows, SPACED)).0, top);
                    top += 6.5;
                }
            }
        }
    }

    #[test]
    fn a_text_that_grows_out_of_the_view_does_not_jump() {
        let most = |lines| Place::default().scrolled(&walk(&whole(lines), SPACED)).1;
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
        set(&mut place, &walk(&rows, SPACED), 400.0);
        let (row, above) = place.at(&walk(&rows, SPACED));
        let line = rows.row(row);
        assert!(rows.open(10));
        let (now, still) = place.at(&walk(&rows, SPACED));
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
                    set(&mut place, &walk(&rows, SMALL), top);
                }
                let (row, above) = place.at(&walk(&rows, SMALL));
                let Some(Row::Same { current: line, .. }) = rows.row(row) else {
                    panic!("a line both have");
                };

                let edited = text.edit(&[(0..0, "x\ny\nz\n")]);
                place.hold(&walk(&rows, SMALL));
                place.follow(mode, &edited);
                let put_in = Hunk {
                    base: 0..0,
                    current: 0..3,
                };
                rows.replace(0..0, vec![put_in], 3);
                let (row, still) = place.at(&walk(&rows, SMALL));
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
        set(
            &mut place,
            &walk(&rows, SMALL),
            removed as f64 * 20.0 + 10.0,
        );
        // Also when the line put in for it is typed in.
        let at = text.start_of(4);
        let edited = text.edit(&[(0..0, "x\n"), (at..at + 1, "L")]);
        place.follow(Mode::Changed, &edited);
        let put_in = Hunk {
            base: 0..0,
            current: 0..1,
        };
        rows.replace(0..0, vec![put_in], 1);
        let (row, above) = place.at(&walk(&rows, SMALL));
        assert_eq!(above, 10.0);
        assert_eq!(rows.row(row), Some(Row::Removed { change: 1, base: 4 }));
        // Without the lines taken out, it stands where they were.
        rows.set_mode(Mode::Whole);
        assert_eq!(place.at(&walk(&rows, SMALL)).0, 5);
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
            set(
                &mut place,
                &walk(&rows, heights),
                rows.row_of(7) as f64 * 20.0,
            );
            let edited = text.edit(&[(text.start_of(6)..text.start_of(9), "")]);
            place.follow(mode, &edited);
            rows.replace(1..1, vec![gone.clone()], -3);
            assert_eq!(rows.row(place.at(&walk(&rows, heights)).0), Some(wanted));
        }
    }

    #[test]
    fn typing_in_the_line_at_the_top_leaves_it_there() {
        let (mut text, mut rows) = ten(Mode::Changed);
        let mut place = Place::default();
        set(
            &mut place,
            &walk(&rows, SMALL),
            rows.row_of(7) as f64 * 20.0,
        );
        let edited = text.edit(&[(text.line(7).end..text.line(7).end, "!")]);
        place.follow(Mode::Changed, &edited);
        let typed = Hunk {
            base: 7..8,
            current: 7..8,
        };
        rows.replace(1..1, vec![typed], 0);
        let top = rows.row(place.at(&walk(&rows, SMALL)).0);
        assert_eq!(
            top,
            Some(Row::Added {
                change: 1,
                current: 7
            })
        );
    }

    #[test]
    fn what_is_read_in_a_broken_line_stays_at_the_top() {
        let words: String = (0..100).map(|n| format!("w{n:03} ")).collect();
        let text = Text::new(&format!("above\n{words}\nbelow\n{}", "more\n".repeat(20)));
        // For four of the words.
        let room = Room {
            columns: 20,
            wide: 1.66,
            widths: Widths::default(),
        };
        let reads = |rows: &Rows, now: &Text, place: &Place| {
            let walk = Walk {
                rows,
                base: &text,
                text: now,
                room: Some(&room),
                heights: SMALL,
                end: None,
            };
            let Spot { part, above } = place.spot(&walk).unwrap();
            assert_eq!(above, 5.0);
            let is_removed = matches!(rows.row(part.row), Some(Row::Removed { .. }));
            let of = if is_removed { &text } else { now };
            of.slice(part.bytes).into_owned()
        };
        let rows = whole(text.lines());
        let walk = Walk {
            base: &text,
            text: &text,
            room: Some(&room),
            ..walk(&rows, SMALL)
        };
        let mut place = Place::default();
        place.put_part(&walk, walk.part(1, 0, Side::After), 0.0);
        place.scroll(&walk, 205.0);
        assert_eq!(reads(&rows, &text, &place), "w040 w041 w042 w043 ");

        let line = text.start_of(1)..text.start_of(2);
        for (at, put_in) in [
            // Many screen lines before it, in the same line, and after it.
            (line.start, "agent ".repeat(80)),
            (line.start + 400, "agent ".repeat(80)),
            // Right before the first word in sight.
            (line.start + 200, "agent ".repeat(80)),
            // The line is parted before it, and one is put in above.
            (line.start + 100, "\n".to_owned()),
            (line.start, "agent\n".to_owned()),
        ] {
            let edited = text.clone().edit(&[(at..at, &put_in)]);
            let mut place = place;
            place.follow(Mode::Whole, &edited);
            let now = edited.after();
            let read = reads(&whole(now.lines()), now, &place);
            assert!(read.contains("w040"), "{read} after {put_in:?} at {at}");
            place.follow(Mode::Whole, &edited.inverse());
            assert_eq!(reads(&rows, &text, &place), "w040 w041 w042 w043 ");
        }

        // The line goes. It can still be read as one taken out, but not in the
        // whole file, where the start of the next one is in its place.
        let edited = text.clone().edit(&[(line, "")]);
        place.follow(Mode::Changed, &edited);
        let gone = Hunk {
            base: 1..2,
            current: 1..1,
        };
        let now = edited.after();
        let mut rows = Rows::new(Mode::Changed, vec![gone], now.lines());
        assert_eq!(reads(&rows, now, &place), "w040 w041 w042 w043 ");
        rows.set_mode(Mode::Whole);
        assert_eq!(reads(&rows, now, &place), "below");
    }
}
