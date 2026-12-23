//! Which line stands on which row, with and without what did not change.
//!
//! There is no list of rows. A file is its changes and the unchanged lines
//! between them, the gaps, and each gap knows the row it starts at. A row or
//! a line is found among them by a binary search, so nothing here grows with
//! the length of the file, and an edit only moves the changes below it.

use std::ops::Range;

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
    /// For the gap before each change and the one after the last, in
    /// [`Mode::Changed`]: the row it starts at, and whether it was opened.
    gaps: Vec<Gap>,
    /// The lines of the current text.
    lines: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Gap {
    row: usize,
    open: bool,
}

impl Rows {
    /// The rows of a current text of `lines` lines that differs from its base
    /// by `changes`, with every fold closed.
    pub fn new(mode: Mode, changes: Vec<Hunk>, lines: usize) -> Self {
        let mut rows = Self {
            mode,
            gaps: vec![Gap::default(); changes.len() + 1],
            changes,
            lines,
        };
        rows.count(0);
        rows
    }

    /// Show the file the other way. Opened folds stay open.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    /// The changes, in order.
    pub fn changes(&self) -> &[Hunk] {
        &self.changes
    }

    /// How many rows there are.
    pub fn count_rows(&self) -> usize {
        match self.mode {
            Mode::Whole => self.lines,
            Mode::Changed => {
                let last = self.changes.len();
                self.gaps[last].row + self.gap_rows(last)
            }
        }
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
        let gap = self.gaps.partition_point(|gap| gap.row <= row) - 1;
        let within = row - self.gaps[gap].row;
        let Some(below) = within.checked_sub(self.gap_rows(gap)) else {
            let Some(fold) = self.fold(gap) else {
                return Some(self.same(gap, within));
            };
            let above = fold.start - self.gap(gap).start;
            return Some(match within {
                _ if within < above => self.same(gap, within),
                _ if within == above => Row::Fold(fold),
                _ => self.same(gap, within - 1 + fold.len()),
            });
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
        let start = self.gaps[next].row;
        if let Some(change) = self.changes.get(next)
            && change.current.contains(&line)
        {
            let within = line - change.current.start;
            return start + self.gap_rows(next) + change.base.len() + within;
        }
        let gap = self.gap(next);
        let within = line - gap.start;
        match self.fold(next) {
            Some(fold) if line >= fold.end => start + within + 1 - fold.len(),
            Some(fold) if line >= fold.start => start + fold.start - gap.start,
            _ => start + within,
        }
    }

    /// The row a line of the base text stands on, if it is shown as taken out.
    pub fn row_of_removed(&self, line: usize) -> Option<usize> {
        let change = self.changes.partition_point(|c| c.base.end <= line);
        let removed = &self.changes.get(change)?.base;
        (self.mode == Mode::Changed && removed.contains(&line))
            .then(|| self.gaps[change].row + self.gap_rows(change) + line - removed.start)
    }

    /// The row a line of the base text stands on, taken out or not. Where the
    /// view shows no lines taken out, the row they were at.
    pub fn row_of_base(&self, line: usize) -> usize {
        let change = self.changes.partition_point(|c| c.base.end <= line);
        let removed = self.changes.get(change).map(|c| &c.base);
        if removed.is_some_and(|removed| removed.contains(&line)) {
            return self
                .row_of_removed(line)
                .unwrap_or_else(|| self.row_of_change(change));
        }
        self.row_of(line - self.gap_in_base(change).start + self.gap(change).start)
    }

    /// The first row of a change. In the whole file, a change that only takes
    /// lines out has none of its own and gives the line below it.
    pub fn row_of_change(&self, change: usize) -> usize {
        match self.mode {
            Mode::Changed => self.gaps[change].row + self.gap_rows(change),
            Mode::Whole => {
                let start = self.changes[change].current.start;
                start.min(self.lines.saturating_sub(1))
            }
        }
    }

    /// The first change that starts below `row`.
    pub fn next_change(&self, row: usize) -> Option<usize> {
        let next = self.changes_from(|start| start <= row);
        (next < self.changes.len()).then_some(next)
    }

    /// The last change that starts above `row`.
    pub fn previous_change(&self, row: usize) -> Option<usize> {
        self.changes_from(|start| start < row).checked_sub(1)
    }

    /// Open the fold that hides `line` of the current text, if one does.
    /// Returns whether rows have moved.
    pub fn open(&mut self, line: usize) -> bool {
        let gap = self.next_at(line);
        let hidden = self.fold(gap).is_some_and(|fold| fold.contains(&line));
        if hidden {
            self.gaps[gap].open = true;
            self.count(gap);
        }
        hidden && self.mode == Mode::Changed
    }

    /// Put `new` in the place of the changes `old`, after an edit that made
    /// the current text longer by `longer` lines. The changes below only move.
    /// A gap stays open where the same lines of the base text were open.
    pub fn replace(&mut self, old: Range<usize>, new: Vec<Hunk>, longer: isize) {
        let first = old.start;
        // Kept in lines of the base text, which an edit does not move.
        let opened: Vec<Range<usize>> = (first..=old.end)
            .filter(|gap| self.gaps[*gap].open)
            .map(|gap| self.gap_in_base(gap))
            .collect();
        for change in &mut self.changes[old.end..] {
            change.current.start = change.current.start.strict_add_signed(longer);
            change.current.end = change.current.end.strict_add_signed(longer);
        }
        self.lines = self.lines.strict_add_signed(longer);
        let last = first + new.len();
        self.gaps
            .splice(first..=old.end, (first..=last).map(|_| Gap::default()));
        self.changes.splice(old, new);
        let mut opened = opened.into_iter().peekable();
        for gap in first..=last {
            let lines = self.gap_in_base(gap);
            while opened.next_if(|open| open.end <= lines.start).is_some() {}
            self.gaps[gap].open = opened.peek().is_some_and(|open| open.start < lines.end);
        }
        self.count(first);
    }

    /// Count the rows again from a gap on.
    fn count(&mut self, from: usize) {
        let mut row = match from.checked_sub(1) {
            None => 0,
            Some(above) => self.gaps[above].row + self.gap_rows(above) + self.changes[above].rows(),
        };
        for gap in from..self.gaps.len() {
            self.gaps[gap].row = row;
            row += self.gap_rows(gap) + self.changes.get(gap).map_or(0, Hunk::rows);
        }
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

    /// The lines of a gap that are folded away. A fold takes a row itself, so
    /// it is not worth one line.
    fn fold(&self, gap: usize) -> Option<Range<usize>> {
        let lines = self.gap(gap);
        let above = if gap == 0 { 0 } else { AROUND };
        let below = if gap == self.changes.len() { 0 } else { AROUND };
        let hidden = lines.len().checked_sub(above + below)?;
        (hidden > 1 && !self.gaps[gap].open).then(|| lines.start + above..lines.end - below)
    }

    fn gap_rows(&self, gap: usize) -> usize {
        self.gap(gap).len() - self.fold(gap).map_or(0, |fold| fold.len() - 1)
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
            if belongs(self.row_of_change(middle)) {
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
        assert_eq!((rows.next_change(0), rows.previous_change(0)), (None, None));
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
            assert_eq!(rows.next_change(0), Some(0));
            assert_eq!(rows.row_of_change(0), first);
            assert_eq!(rows.next_change(first), Some(1));
            assert_eq!(rows.row_of_change(1), second);
            assert_eq!(rows.next_change(second), None);
            assert_eq!(rows.previous_change(second), Some(0));
            assert_eq!(rows.previous_change(first), None);
        }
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
        let mut line = 0;
        for at in 0..rows.count_rows() {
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
                }
            }
        }
        assert_eq!(line, rows.lines);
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

            // Take a change out of the middle, with what it did.
            if count > 0 {
                let gone = dice.below(count);
                let change = rows.changes()[gone].clone();
                let longer = change.base.len() as isize - change.current.len() as isize;
                rows.replace(gone..gone + 1, Vec::new(), longer);
                check(&rows);
                let mut fresh = Rows::new(Mode::Changed, rows.changes.clone(), rows.lines);
                for (gap, kept) in fresh.gaps.iter_mut().zip(&rows.gaps) {
                    gap.open = kept.open;
                }
                fresh.count(0);
                assert_eq!(fresh.gaps, rows.gaps);
            }
            rows.set_mode(Mode::Whole);
            check(&rows);
        }
    }
}
