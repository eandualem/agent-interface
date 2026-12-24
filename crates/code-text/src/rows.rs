//! Which line stands on which row, with and without what did not change.
//!
//! There is no list of rows. A file is its changes and the unchanged lines
//! between them, the gaps, and each gap knows the row it starts at and the
//! folds above it, which are higher than other rows. A row or
//! a line is found among them by a binary search, so nothing here grows with
//! the length of the file, and an edit only moves the changes below it.
//!
//! What the person opened is kept in lines of the base text. Those stay as
//! they are while changes come, join and go.

use std::{cmp::Ordering, ops::Range, sync::Arc};

use crate::{text::next_version, wraps::Wraps};

/// Unchanged lines that stay in sight on each side of a change.
const AROUND: usize = 3;

/// Lines of the base text and the lines of the current text in their place.
/// Either can be empty, not both. Lines count from 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    /// The lines taken out.
    pub base: Range<usize>,
    /// The lines put in.
    pub current: Range<usize>,
}

impl Hunk {
    fn rows(&self) -> usize {
        self.base.len() + self.current.len()
    }
}

/// What is shown of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The changes and a few lines around each, with the lines taken out.
    Changed,
    /// Every line of the current text, and no other.
    Whole,
}

/// What stands on a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// A line that both texts have.
    Same {
        /// Its place in the base text.
        base: usize,
        /// Its place in the current text.
        current: usize,
    },
    /// A line only the base text has.
    Removed {
        /// The number of the change.
        change: usize,
        /// Its place in the base text.
        base: usize,
    },
    /// A line only the current text has.
    Added {
        /// The number of the change.
        change: usize,
        /// Its place in the current text.
        current: usize,
    },
    /// Lines of the current text that are folded away.
    Fold(Range<usize>),
}

/// The rows of one file.
#[derive(Clone, Debug)]
pub struct Rows {
    mode: Mode,
    /// In order, with at least one unchanged line between two.
    changes: Vec<Hunk>,
    /// What stands above each gap in [`Mode::Changed`]: the gaps before each
    /// change, and the one after the last. Then all there is.
    gaps: Vec<Above>,
    /// Lines of the base text that were opened, in order and apart.
    opened: Vec<Range<usize>>,
    /// The lines of the current text.
    lines: usize,
    /// `None` where no line is broken.
    wrapped: Option<Wrapped>,
    /// Another one after every change of the rows.
    version: u64,
}

/// The screen lines that the lines of both texts take, as they were counted
/// last. Lines can have been typed in since then, so what is made of it is
/// only right enough for the thumb.
#[derive(Clone, Debug, Default)]
pub struct Wrapped {
    /// Of the base text.
    pub base: Arc<Wraps>,
    /// Of the current text.
    pub current: Arc<Wraps>,
}

/// How much there is above something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Above {
    rows: usize,
    /// How many of these are folds.
    folds: usize,
    /// The screen lines of these beyond one for each.
    more: usize,
}

/// Where a step to another change starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// The change the person is at. Several can share a row in the whole
    /// file, so only its number leads past it.
    Change(usize),
    /// A row, after scrolling away from any change.
    Row(usize),
}

impl Rows {
    /// The rows of a current text of `lines` lines that differs from its base
    /// by `changes`, with every fold closed.
    pub fn new(mode: Mode, changes: Vec<Hunk>, lines: usize) -> Self {
        let mut rows = Self {
            mode,
            gaps: vec![Above::default(); changes.len() + 2],
            opened: Vec::new(),
            changes,
            lines,
            wrapped: None,
            version: next_version(),
        };
        rows.count(0, usize::MAX);
        rows
    }

    /// Take how many screen lines each line has, or that no line is broken.
    pub fn wrap(&mut self, wrapped: Option<Wrapped>) {
        self.wrapped = wrapped;
        self.count(0, usize::MAX);
    }

    /// Whether lines can take more than one screen line. What is counted of
    /// those is then only as good as the last count.
    pub(crate) fn is_wrapped(&self) -> bool {
        self.wrapped.is_some()
    }

    /// The count of the base text, which is right as long as the room is.
    pub(crate) fn wrapped_base(&self) -> Option<Arc<Wraps>> {
        self.wrapped.as_ref().map(|wrapped| wrapped.base.clone())
    }

    /// Let go what was kept in lines of the base text, as another one takes its
    /// place: the folds that were opened, and its count. The changes from the
    /// new one are to be put in next.
    pub(crate) fn forget_base(&mut self) {
        self.opened.clear();
        if let Some(wrapped) = &mut self.wrapped {
            wrapped.base = Arc::default();
        }
    }

    /// Rows of the same version are the same.
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    /// What is shown of the file.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Show the file the other way. Opened folds stay open.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.version = next_version();
    }

    /// The changes, in order.
    pub fn changes(&self) -> &[Hunk] {
        &self.changes
    }

    /// How many rows there are.
    pub fn count_rows(&self) -> usize {
        match self.mode {
            Mode::Whole => self.lines,
            Mode::Changed => self.gaps[self.changes.len() + 1].rows,
        }
    }

    /// How many of the rows above `row` are folds. Past the last row, all.
    pub fn folds_above(&self, row: usize) -> usize {
        if self.mode == Mode::Whole {
            return 0;
        }
        let gap = self.gaps.partition_point(|above| above.rows <= row) - 1;
        let above = self.gaps[gap];
        if gap > self.changes.len() {
            return above.folds;
        }
        // The line that would stand on the row if no fold above hid any.
        let line = self.gap(gap).start + row - above.rows;
        let mut hidden = 0;
        let higher = self.folds(gap).take_while(|fold| {
            let is_above = fold.start < line + hidden;
            hidden += fold.len() - 1;
            is_above
        });
        above.folds + higher.count()
    }

    /// How many screen lines the rows above `row` take beyond one for each.
    /// Past the last row, all.
    pub fn more_above(&self, row: usize) -> usize {
        if self.wrapped.is_none() {
            return 0;
        }
        if self.mode == Mode::Whole {
            return self.more(0..0, 0..row.min(self.lines));
        }
        let gap = self.gaps.partition_point(|above| above.rows <= row) - 1;
        let above = self.gaps[gap];
        if gap > self.changes.len() {
            return above.more;
        }
        let within = row - above.rows;
        let in_gap = within.min(self.gap_rows(gap));
        let more = above.more + self.more_in_gap(gap, in_gap);
        let Some(Hunk { base, current }) = self.changes.get(gap) else {
            return more;
        };
        let removed = (within - in_gap).min(base.len());
        let added = within - in_gap - removed;
        more + self.more(
            base.start..base.start + removed,
            current.start..current.start + added,
        )
    }

    /// What stands on `row`, or `None` past the last one.
    pub fn row(&self, row: usize) -> Option<Row> {
        if row >= self.count_rows() {
            return None;
        }
        if self.mode == Mode::Whole {
            let next = self.next_at(row);
            return Some(match self.changes.get(next) {
                Some(change) if change.current.contains(&row) => Row::Added {
                    change: next,
                    current: row,
                },
                _ => self.same(next, row - self.gap(next).start),
            });
        }
        let gap = self.gaps.partition_point(|above| above.rows <= row) - 1;
        let within = row - self.gaps[gap].rows;
        let Some(below) = within.checked_sub(self.gap_rows(gap)) else {
            // Lines hidden above this row, beyond the row of their fold.
            let (start, mut hidden) = (self.gap(gap).start, 0);
            for fold in self.folds(gap) {
                match (start + within + hidden).cmp(&fold.start) {
                    Ordering::Less => break,
                    Ordering::Equal => return Some(Row::Fold(fold)),
                    Ordering::Greater => hidden += fold.len() - 1,
                }
            }
            return Some(self.same(gap, within + hidden));
        };
        let change = &self.changes[gap];
        Some(match below.checked_sub(change.base.len()) {
            None => Row::Removed {
                change: gap,
                base: change.base.start + below,
            },
            Some(added) => Row::Added {
                change: gap,
                current: change.current.start + added,
            },
        })
    }

    /// The row a line of the current text stands on, or the fold over it.
    pub fn row_of(&self, line: usize) -> usize {
        if self.mode == Mode::Whole {
            return line;
        }
        let next = self.next_at(line);
        let start = self.gaps[next].rows;
        if let Some(change) = self.changes.get(next)
            && change.current.contains(&line)
        {
            let within = line - change.current.start;
            return start + self.gap_rows(next) + change.base.len() + within;
        }
        let hidden: usize = self
            .folds(next)
            .take_while(|fold| fold.start <= line)
            .map(|fold| (line - fold.start).min(fold.len() - 1))
            .sum();
        start + line - self.gap(next).start - hidden
    }

    /// The row a line of the base text stands on, if it is shown as taken out.
    pub fn row_of_removed(&self, line: usize) -> Option<usize> {
        let change = self.changes.partition_point(|c| c.base.end <= line);
        let removed = &self.changes.get(change)?.base;
        (self.mode == Mode::Changed && removed.contains(&line))
            .then(|| self.gaps[change].rows + self.gap_rows(change) + line - removed.start)
    }

    /// The row a line of the base text stands on, taken out or not. Where the
    /// view shows no lines taken out, the row they were at.
    pub fn row_of_base(&self, line: usize) -> usize {
        let change = self.changes.partition_point(|c| c.base.end <= line);
        let removed = self.changes.get(change).map(|c| &c.base);
        if removed.is_some_and(|removed| removed.contains(&line)) {
            let row = self.row_of_removed(line);
            return row.or(self.row_of_change(change)).unwrap_or(0);
        }
        self.row_of(line - self.gap_in_base(change).start + self.gap(change).start)
    }

    /// The line of the base text that is this line of the current one, if it
    /// did not change.
    pub fn in_base(&self, line: usize) -> Option<usize> {
        let gap = self.next_at(line);
        let within = line.checked_sub(self.gap(gap).start)?;
        let change = self.changes.get(gap);
        change
            .is_none_or(|change| line < change.current.start)
            .then(|| self.gap_in_base(gap).start + within)
    }

    /// The first row of a change. In the whole file, a change that only takes
    /// lines out has none of its own: it gives the line below it, or the last
    /// one, or `None` where the current text is empty.
    pub fn row_of_change(&self, change: usize) -> Option<usize> {
        match self.mode {
            Mode::Changed => Some(self.gaps[change].rows + self.gap_rows(change)),
            Mode::Whole => {
                let last = self.lines.checked_sub(1)?;
                Some(self.changes[change].current.start.min(last))
            }
        }
    }

    /// The change after this one, or the first that starts below a row.
    pub fn next_change(&self, from: At) -> Option<usize> {
        let next = match from {
            At::Change(change) => change + 1,
            At::Row(row) => self.changes_from(|start| start <= row),
        };
        (next < self.changes.len()).then_some(next)
    }

    /// The change before this one, or the last that starts above a row.
    pub fn previous_change(&self, from: At) -> Option<usize> {
        match from {
            At::Change(change) => change.checked_sub(1),
            At::Row(row) => self.changes_from(|start| start < row).checked_sub(1),
        }
    }

    /// Open the fold that hides `line` of the current text, if one does.
    /// Returns whether rows have moved.
    pub fn open(&mut self, line: usize) -> bool {
        let gap = self.next_at(line);
        let Some(fold) = self.folds(gap).find(|fold| fold.contains(&line)) else {
            return false;
        };
        let (lines, base) = (self.gap(gap), self.gap_in_base(gap));
        // With the lines around it, which only stay in sight while there is a
        // change beside them.
        let start = fold.start.saturating_sub(AROUND).max(lines.start);
        let end = (fold.end + AROUND).min(lines.end);
        let mut open = start - lines.start + base.start..end - lines.start + base.start;
        let first = self.opened.partition_point(|other| other.end < open.start);
        let after = self.opened.partition_point(|other| other.start <= open.end);
        let touched = &self.opened[first..after];
        if let (Some(above), Some(below)) = (touched.first(), touched.last()) {
            open = open.start.min(above.start)..open.end.max(below.end);
        }
        self.opened.splice(first..after, [open]);
        self.count(gap, usize::MAX);
        self.mode == Mode::Changed
    }

    /// Put `new` in the place of the changes `old`, after an edit that made
    /// the current text longer by `longer` lines. The changes below only move.
    pub fn replace(&mut self, old: Range<usize>, new: Vec<Hunk>, longer: isize) {
        let first = old.start;
        // A letter typed in a changed line leaves all that follow as they are.
        let same = if longer == 0 && new.len() == old.len() {
            old.end
        } else {
            usize::MAX
        };
        if longer != 0 {
            for change in &mut self.changes[old.end..] {
                change.current.start = change.current.start.strict_add_signed(longer);
                change.current.end = change.current.end.strict_add_signed(longer);
            }
        }
        self.lines = self.lines.strict_add_signed(longer);
        self.changes.splice(old, new);
        self.gaps.resize(self.changes.len() + 2, Above::default());
        self.count(first, same);
    }

    /// Count the rows again from a gap on. What stands above it has not
    /// changed. Nor has any change from number `same` on, so past those before
    /// it, counting ends as soon as a sum comes out as it was.
    fn count(&mut self, from: usize, same: usize) {
        self.version = next_version();
        for gap in from..=self.changes.len() {
            let mut above = self.gaps[gap];
            above.rows += self.gap(gap).len() + self.changes.get(gap).map_or(0, Hunk::rows);
            above.more += self.more(0..0, self.gap(gap));
            if let Some(change) = self.changes.get(gap) {
                above.more += self.more(change.base.clone(), change.current.clone());
            }
            for fold in self.folds(gap) {
                above.rows -= fold.len() - 1;
                above.folds += 1;
                above.more -= self.more(0..0, fold);
            }
            let before = std::mem::replace(&mut self.gaps[gap + 1], above);
            if gap >= same && before == above {
                break;
            }
        }
    }

    /// The screen lines that lines of both texts take beyond one for each.
    fn more(&self, base: Range<usize>, current: Range<usize>) -> usize {
        self.wrapped.as_ref().map_or(0, |wrapped| {
            let more = |wraps: &Wraps, lines: Range<usize>| {
                wraps.above(lines.end) - wraps.above(lines.start) - lines.len()
            };
            more(&wrapped.base, base) + more(&wrapped.current, current)
        })
    }

    /// The same for the first rows of a gap. A fold is one screen line.
    fn more_in_gap(&self, gap: usize, rows: usize) -> usize {
        let start = self.gap(gap).start;
        let (mut end, mut folded) = (start + rows, 0);
        for fold in self.folds(gap) {
            if fold.start >= end {
                break;
            }
            end += fold.len() - 1;
            folded += self.more(0..0, fold);
        }
        self.more(0..0, start..end) - folded
    }

    /// The number of the change that holds `line`, else of the next one.
    fn next_at(&self, line: usize) -> usize {
        self.changes.partition_point(|c| c.current.end <= line)
    }

    /// The lines of the current text in a gap.
    fn gap(&self, gap: usize) -> Range<usize> {
        let start = gap
            .checked_sub(1)
            .map_or(0, |i| self.changes[i].current.end);
        let end = self
            .changes
            .get(gap)
            .map_or(self.lines, |c| c.current.start);
        start..end
    }

    fn gap_in_base(&self, gap: usize) -> Range<usize> {
        let start = gap.checked_sub(1).map_or(0, |i| self.changes[i].base.end);
        start..start + self.gap(gap).len()
    }

    /// The lines of a gap that are folded away: all but those around a change
    /// and those that were opened. A fold takes a row itself, so it is not
    /// worth one line.
    fn folds(&self, gap: usize) -> impl Iterator<Item = Range<usize>> {
        let (lines, base) = (self.gap(gap), self.gap_in_base(gap));
        let above = if gap == 0 { 0 } else { AROUND };
        let below = if gap == self.changes.len() { 0 } else { AROUND };
        let mut from = lines.start + above;
        let end = lines.end.saturating_sub(below).max(from);
        let first = self.opened.partition_point(|open| open.end <= base.start);
        self.opened[first..]
            .iter()
            .take_while(move |open| open.start < base.end)
            .map(move |open| {
                let start = open.start.max(base.start) - base.start + lines.start;
                start..open.end - base.start + lines.start
            })
            .chain(std::iter::once(end..end))
            .filter_map(move |open| {
                let fold = from..open.start.min(end);
                from = from.max(open.end);
                (fold.len() > 1).then_some(fold)
            })
    }

    fn gap_rows(&self, gap: usize) -> usize {
        let change = self.changes.get(gap).map_or(0, Hunk::rows);
        self.gaps[gap + 1].rows - self.gaps[gap].rows - change
    }

    fn same(&self, gap: usize, within: usize) -> Row {
        Row::Same {
            base: self.gap_in_base(gap).start + within,
            current: self.gap(gap).start + within,
        }
    }

    /// How many changes, from the first, start on a row that `belongs` takes.
    fn changes_from(&self, belongs: impl Fn(usize) -> bool) -> usize {
        let (mut low, mut high) = (0, self.changes.len());
        while low < high {
            let middle = low.midpoint(high);
            if belongs(self.row_of_change(middle).unwrap_or(0)) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        diff,
        text::Text,
        wraps::{Room, Widths},
    };

    fn hunk(base: Range<usize>, current: Range<usize>) -> Hunk {
        Hunk { base, current }
    }

    /// One letter a row: a line both have, one taken out, one put in, a fold.
    fn drawn(rows: &Rows) -> String {
        (0..rows.count_rows())
            .map(|row| match rows.row(row).unwrap() {
                Row::Same { .. } => ' ',
                Row::Removed { .. } => '-',
                Row::Added { .. } => '+',
                Row::Fold(_) => '~',
            })
            .collect()
    }

    /// Twenty lines, of which line 8 was changed and one put in at the end.
    fn twenty() -> Rows {
        let changes = vec![hunk(8..9, 8..9), hunk(19..19, 19..20)];
        Rows::new(Mode::Changed, changes, 20)
    }

    #[test]
    fn a_change_keeps_three_lines_around_it_and_a_fold_opens() {
        let mut rows = twenty();
        assert_eq!(drawn(&rows), "~   -+   ~   +");
        assert_eq!(rows.row(0), Some(Row::Fold(0..5)));
        assert_eq!(rows.row(9), Some(Row::Fold(12..16)));
        assert_eq!(rows.row(14), None);

        assert!(rows.open(13));
        assert!(!rows.open(13), "it is open");
        assert!(!rows.open(9), "it was never hidden");
        assert_eq!(drawn(&rows), "~   -+          +");

        rows.set_mode(Mode::Whole);
        assert_eq!(drawn(&rows), "        +          +");
        rows.set_mode(Mode::Changed);
        assert_eq!(drawn(&rows), "~   -+          +");
    }

    #[test]
    fn a_fold_never_hides_a_single_line() {
        let folded = |between: usize| {
            let second = 2 + between;
            let changes = vec![hunk(1..2, 1..2), hunk(second..second, second..second + 1)];
            drawn(&Rows::new(Mode::Changed, changes, second + 1))
        };
        assert_eq!(folded(7), " -+       +");
        assert_eq!(folded(8), " -+   ~   +");
    }

    #[test]
    fn a_file_without_changes_and_an_empty_one() {
        let rows = Rows::new(Mode::Changed, Vec::new(), 9);
        assert_eq!(rows.row(0), Some(Row::Fold(0..9)));
        assert_eq!(rows.next_change(At::Row(0)), None);
        assert_eq!(rows.previous_change(At::Row(0)), None);
        assert_eq!(Rows::new(Mode::Changed, Vec::new(), 0).count_rows(), 0);
        // All of it taken out.
        let gone = Rows::new(Mode::Changed, vec![hunk(0..2, 0..0)], 0);
        assert_eq!(drawn(&gone), "--");
        assert_eq!(gone.row_of_removed(1), Some(1));
    }

    #[test]
    fn the_changes_are_reached_one_after_another() {
        for (mode, starts) in [(Mode::Changed, [4, 13]), (Mode::Whole, [8, 19])] {
            let mut rows = twenty();
            rows.set_mode(mode);
            let [first, second] = starts;
            assert_eq!(rows.next_change(At::Row(0)), Some(0));
            assert_eq!(rows.row_of_change(0), Some(first));
            assert_eq!(rows.next_change(At::Row(first)), Some(1));
            assert_eq!(rows.row_of_change(1), Some(second));
            assert_eq!(rows.next_change(At::Row(second)), None);
            assert_eq!(rows.previous_change(At::Row(second)), Some(0));
            assert_eq!(rows.previous_change(At::Row(first)), None);
        }
    }

    #[test]
    fn changes_that_share_a_row_are_all_reached() {
        // Of a, b, c only b is left.
        let changes = vec![hunk(0..1, 0..0), hunk(2..3, 1..1)];
        let rows = Rows::new(Mode::Whole, changes, 1);
        assert_eq!(
            (rows.row_of_change(0), rows.row_of_change(1)),
            (Some(0), Some(0))
        );
        assert_eq!(rows.next_change(At::Change(0)), Some(1));
        assert_eq!(rows.next_change(At::Change(1)), None);
        assert_eq!(rows.previous_change(At::Change(1)), Some(0));
        assert_eq!(rows.previous_change(At::Change(0)), None);
        // Nothing is left, so there is no row to go to.
        let gone = Rows::new(Mode::Whole, vec![hunk(0..3, 0..0)], 0);
        assert_eq!(gone.row_of_change(0), None);
        assert_eq!(gone.next_change(At::Row(0)), None);
    }

    #[test]
    fn a_change_taken_back_and_made_again_opens_and_closes_nothing() {
        let middle = hunk(10..11, 10..11);
        let mut rows = Rows::new(Mode::Changed, vec![middle.clone()], 21);
        assert!(rows.open(0));
        let before = drawn(&rows);
        assert_eq!(before, "          -+   ~");
        rows.replace(0..1, Vec::new(), 0);
        assert_eq!(drawn(&rows), "          ~", "only what was opened");
        assert_eq!(rows.row(10), Some(Row::Fold(10..21)));
        rows.replace(0..0, vec![middle.clone()], 0);
        assert_eq!(drawn(&rows), before);

        // The same after all of it was deleted.
        rows.replace(0..1, vec![hunk(0..21, 0..0)], -21);
        assert_eq!(drawn(&rows), "-".repeat(21));
        rows.replace(0..1, vec![middle], 21);
        assert_eq!(drawn(&rows), before);
    }

    #[test]
    fn typing_in_an_opened_fold_keeps_both_its_halves_open() {
        let mut rows = Rows::new(Mode::Changed, vec![hunk(40..41, 40..41)], 80);
        assert!(rows.open(10));
        // Two lines put in at line 10: a change of their own.
        rows.replace(0..0, vec![hunk(10..10, 10..12)], 2);
        assert_eq!(rows.changes()[1], hunk(40..41, 42..43));
        assert_eq!(rows.row_of(5), 5);
        assert_eq!(rows.row_of(30), 30);
        // The fold below was never opened.
        assert_eq!(rows.row(47), Some(Row::Fold(46..82)));
        // Taken back, the lines around them are still open.
        rows.replace(0..1, Vec::new(), -2);
        assert_eq!(rows.row_of(30), 30);
        assert_eq!(rows.count_rows(), 40 + 2 + 3 + 1);
    }

    struct Dice(u64);

    impl Dice {
        fn below(&mut self, end: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % end as u64) as usize
        }
    }

    fn some(dice: &mut Dice, count: usize) -> Vec<Hunk> {
        let mut changes = Vec::new();
        let (mut base, mut current) = (0, 0);
        for _ in 0..count {
            let gap = 1 + dice.below(12);
            let removed = dice.below(4);
            let added = dice.below(4).max(usize::from(removed == 0));
            base += gap;
            current += gap;
            changes.push(hunk(base..base + removed, current..current + added));
            base += removed;
            current += added;
        }
        changes
    }

    /// Every line stands on one row, in order, and is found there again.
    fn check(rows: &Rows) {
        let (mut line, mut folds) = (0, 0);
        for at in 0..rows.count_rows() {
            assert_eq!(rows.folds_above(at), folds);
            match rows.row(at).unwrap() {
                Row::Same { current, base } => {
                    assert_eq!(current, line);
                    assert_eq!(rows.row_of(current), at);
                    assert_eq!(rows.row_of_base(base), at);
                    let above = rows.changes().iter().filter(|c| c.current.end <= current);
                    let moved = above.fold(0, |moved, change| {
                        moved + change.current.len() as isize - change.base.len() as isize
                    });
                    assert_eq!(base as isize + moved, current as isize);
                    line += 1;
                }
                Row::Added { change, current } => {
                    assert_eq!(current, line);
                    assert_eq!(rows.row_of(current), at);
                    assert!(rows.changes()[change].current.contains(&current));
                    line += 1;
                }
                Row::Removed { change, base } => {
                    assert_eq!(rows.row_of_removed(base), Some(at));
                    assert!(rows.changes()[change].base.contains(&base));
                }
                Row::Fold(lines) => {
                    assert_eq!(lines.start, line);
                    assert!(lines.clone().all(|line| rows.row_of(line) == at));
                    line = lines.end;
                    folds += 1;
                }
            }
        }
        assert_eq!(rows.folds_above(rows.count_rows()), folds);
        assert_eq!(line, rows.lines);
    }

    /// All is right, and as a new count of the same changes would have it.
    fn as_new(rows: &Rows) {
        check(rows);
        let mut fresh = Rows::new(Mode::Changed, rows.changes.clone(), rows.lines);
        fresh.opened.clone_from(&rows.opened);
        fresh.count(0, usize::MAX);
        assert_eq!(fresh.gaps, rows.gaps);
    }

    #[test]
    fn many_edits_in_one_step_give_what_a_new_count_would() {
        let mut dice = Dice(6);
        for round in 0..60 {
            // No line is there twice, so there is only one right answer.
            let line = |n: usize| match n % 40 {
                0 => format!("other {n}\n"),
                _ => format!("{n}\n"),
            };
            let base = Text::new(&(0..400).map(|n| format!("{n}\n")).collect::<String>());
            let before = Text::new(&(0..400).map(line).collect::<String>());
            let changes = diff::compare(&base, &before);
            let mut rows = Rows::new(Mode::Changed, changes.clone(), before.lines());
            for _ in 0..dice.below(5) {
                rows.open(dice.below(rows.lines));
            }

            // Every line of a stretch, or some here and there.
            let far = 1 + round % 3 * 20;
            let mut edits = Vec::new();
            let mut line = dice.below(40);
            while line < 400 {
                let bytes = before.start_of(line)..before.start_of(line + 1);
                edits.push(match dice.below(8) {
                    0 => (bytes, String::new()),
                    1 => (bytes.start..bytes.start, format!("new {line}\n")),
                    _ => (bytes.start..bytes.start, "    ".to_owned()),
                });
                line += 1 + dice.below(far);
            }
            // Those that touch are no edits of one step.
            edits.dedup_by(|below, above| above.0.end == below.0.start);
            let mut text = before.clone();
            let edited = text.edit(&edits);
            assert!(diff::follow(&mut rows, &base, &edited));
            assert_eq!(rows.changes(), diff::compare(&base, &text));
            as_new(&rows);
            assert!(diff::follow(&mut rows, &base, &edited.inverse()));
            assert_eq!(rows.changes(), changes);
            as_new(&rows);
        }
    }

    #[test]
    fn rows_and_lines_agree_and_an_edit_gives_what_a_new_count_would() {
        let mut dice = Dice(5);
        for _ in 0..300 {
            let count = dice.below(9);
            let changes = some(&mut dice, count);
            let end = changes.last().map_or(0, |change| change.current.end);
            let mut rows = Rows::new(Mode::Changed, changes, end + 1 + dice.below(12));
            for _ in 0..dice.below(4) {
                rows.open(dice.below(rows.lines));
            }
            check(&rows);

            if count > 0 {
                // A line above a change is typed in, then one of the change.
                let typed = dice.below(count);
                let mut change = rows.changes()[typed].clone();
                if rows.gap(typed).len() > 1 {
                    change.base.start -= 1;
                    change.current.start -= 1;
                }
                for _ in 0..2 {
                    rows.replace(typed..typed + 1, vec![change.clone()], 0);
                    as_new(&rows);
                }

                // Take a change out of the middle, with what it did.
                let gone = dice.below(count);
                let change = rows.changes()[gone].clone();
                let longer = change.base.len() as isize - change.current.len() as isize;
                rows.replace(gone..gone + 1, Vec::new(), longer);
                as_new(&rows);
            }
            rows.set_mode(Mode::Whole);
            check(&rows);
        }
    }

    #[test]
    fn the_screen_lines_above_a_row_are_those_of_the_rows_there() {
        let text = |lines: usize| -> Text {
            let lines = (0..lines).map(|line| "word ".repeat(line * 7 % 5) + "\n");
            Text::new(&lines.collect::<String>())
        };
        let room = Room {
            columns: 8,
            wide: 2.0,
            widths: Widths::default(),
        };
        let (base, current) = (text(61), text(63));
        let count = |text: &Text| Arc::new(Wraps::new(text, &room));
        let wrapped = Wrapped {
            base: count(&base),
            current: count(&current),
        };
        let taken = |rows: &Rows, row| {
            let (wraps, line) = match rows.row(row).unwrap() {
                Row::Fold(_) => return 0,
                Row::Removed { base, .. } => (&wrapped.base, base),
                Row::Same { current, .. } | Row::Added { current, .. } => {
                    (&wrapped.current, current)
                }
            };
            wraps.above(line + 1) - wraps.above(line) - 1
        };
        let check = |rows: &Rows| {
            let mut more = 0;
            for row in 0..rows.count_rows() {
                assert_eq!(rows.more_above(row), more, "row {row}");
                more += taken(rows, row);
            }
            assert!(more > 0);
            assert_eq!(rows.more_above(rows.count_rows()), more);
            assert_eq!(rows.more_above(rows.count_rows() + 9), more);
        };
        let changes = vec![hunk(12..15, 12..14), hunk(40..40, 39..42)];
        let mut rows = Rows::new(Mode::Changed, changes, 63);
        assert_eq!(rows.more_above(20), 0);
        rows.wrap(Some(wrapped.clone()));
        check(&rows);
        rows.open(25);
        check(&rows);
        rows.set_mode(Mode::Whole);
        check(&rows);
        // Until they are counted again, lines count as those that stood there.
        rows.set_mode(Mode::Changed);
        rows.replace(1..2, vec![hunk(40..41, 39..47)], 4);
        check(&rows);
        rows.wrap(None);
        assert_eq!(rows.more_above(20), 0);
    }
}
