//! The file that is open: its text, what changed in it, and where the person
//! is.
//!
//! Every edit goes through here, so the rows, the reader's place and the
//! cursor always speak of the same text.

use std::ops::Range;

use crate::{
    diff,
    place::{Heights, Place},
    rows::{Hunk, Mode, Row, Rows},
    text::{Edited, Selection, Text},
};

/// One open file.
#[derive(Debug)]
pub struct Open {
    base: Text,
    text: Text,
    rows: Rows,
    place: Place,
    selection: Selection,
    /// Where the person was before a program wrote the file. `None` once
    /// they have moved in the text there is now.
    left: Option<Left>,
    /// The changes in the rows are those of this text.
    compared: bool,
    /// They are also as few as they can be.
    settled: bool,
}

/// Where the person was when they last moved, and in which text. A program
/// that writes a file in two steps makes it short for a moment, and their line
/// would be lost in between.
#[derive(Debug)]
struct Left {
    text: Text,
    place: Place,
    selection: Selection,
    /// The line of the cursor was not folded away.
    in_sight: bool,
}

/// A new text of the file from the disk, prepared in the background.
#[derive(Debug)]
pub struct Arrived {
    edited: Edited,
    changes: Vec<Hunk>,
}

impl Arrived {
    /// Compare a text with what it is to replace, [`Open::left`], and with the
    /// base. This belongs in the background, once at a time.
    pub fn new(base: &Text, left: &Text, text: &Text) -> Self {
        Self {
            edited: diff::between(left, text),
            changes: diff::compare(base, text),
        }
    }
}

impl Open {
    /// Show a file from its first row on. Its changes come later, through
    /// [`Open::compared`].
    pub fn new(base: Text, text: Text, mode: Mode) -> Self {
        Self {
            rows: Rows::new(mode, Vec::new(), text.lines()),
            base,
            text,
            place: Place::default(),
            selection: Selection::default(),
            left: None,
            compared: false,
            settled: false,
        }
    }

    /// The text the changes are counted from.
    pub fn base(&self) -> &Text {
        &self.base
    }

    /// The text as it is now.
    pub fn text(&self) -> &Text {
        &self.text
    }

    /// Which line stands on which row.
    pub fn rows(&self) -> &Rows {
        &self.rows
    }

    /// Where the view starts.
    pub fn place(&self) -> &Place {
        &self.place
    }

    /// What is selected, and the cursor.
    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// Whether the text is to be compared with its base in the background,
    /// for [`Open::compared`]. Never more than once at a time: the next time
    /// starts after an answer, also after one that came too late.
    pub fn wants_comparison(&self) -> bool {
        !self.settled
    }

    /// Take the changes of the whole text of a version. Returns `false` if
    /// the text is another one by now.
    pub fn compared(&mut self, version: u64, changes: Vec<Hunk>) -> bool {
        if version != self.text.version() {
            return false;
        }
        let in_sight = self.cursor_in_sight();
        self.rows.replace(0..self.rows.changes().len(), changes, 0);
        self.keep_in_sight(in_sight);
        (self.compared, self.settled) = (true, true);
        true
    }

    /// Edit the text for the person, as [`Text::edit`] does, and put the
    /// cursor where they are then.
    pub fn edit(&mut self, edits: &[(Range<usize>, &str)], selection: Selection) -> Edited {
        let edited = self.text.edit(edits);
        self.place.hold(&self.rows);
        self.place.follow(self.rows.mode(), &edited);
        self.selection = selection;
        self.left = None;
        if self.compared {
            self.settled &= diff::follow(&mut self.rows, &self.base, &edited);
        } else {
            let longer = self.text.lines() as isize - edited.before().lines() as isize;
            self.rows.replace(0..0, Vec::new(), longer);
        }
        self.keep_in_sight(self.compared);
        edited
    }

    /// The text the person was in when they last moved. A new text from the
    /// disk is compared with this one.
    pub fn left(&self) -> &Text {
        self.left.as_ref().map_or(&self.text, |left| &left.text)
    }

    /// Show a new text from the disk, in the place of one that holds nothing
    /// unsaved. The person stays where they are. Returns `false` if they have
    /// moved to another text since [`Open::left`] was asked.
    pub fn arrived(&mut self, arrived: Arrived) -> bool {
        let Arrived { edited, changes } = arrived;
        if edited.before().version() != self.left().version() {
            return false;
        }
        let left = self.left.take().unwrap_or_else(|| {
            self.place.hold(&self.rows);
            Left {
                text: self.text.clone(),
                place: self.place,
                selection: self.selection,
                in_sight: self.cursor_in_sight(),
            }
        });
        let in_sight = left.in_sight;
        self.place = left.place;
        self.place.follow(self.rows.mode(), &edited);
        self.selection = left.selection.follow(&edited);
        if !edited.is_nothing() {
            self.left = Some(left);
        }
        let longer = edited.after().lines() as isize - self.text.lines() as isize;
        self.text = edited.after().clone();
        let all = 0..self.rows.changes().len();
        self.rows.replace(all, changes, longer);
        self.keep_in_sight(in_sight);
        (self.compared, self.settled) = (true, true);
        true
    }

    /// Scroll by some pixels, down if positive.
    pub fn scroll(&mut self, heights: Heights, pixels: f64) {
        let before = self.place;
        self.place.scroll(&self.rows, heights, pixels);
        self.left_from(before);
    }

    /// Start the view some pixels down.
    pub fn scroll_to(&mut self, heights: Heights, top: f64) {
        self.place.set(&self.rows, heights, top);
        self.left = None;
    }

    /// Bring a row into sight.
    pub fn show(&mut self, heights: Heights, row: usize) {
        let before = self.place;
        self.place.show(&self.rows, heights, row);
        self.left_from(before);
    }

    /// Select something, or put the cursor somewhere.
    pub fn select(&mut self, selection: Selection) {
        self.selection = selection;
        self.left = None;
    }

    /// Show the file the other way.
    pub fn set_mode(&mut self, mode: Mode) {
        self.rows.set_mode(mode);
    }

    /// Open the fold that hides a line, if one does.
    pub fn unfold(&mut self, line: usize) {
        self.rows.open(line);
    }

    fn left_from(&mut self, before: Place) {
        if self.place != before {
            self.left = None;
        }
    }

    fn cursor_in_sight(&self) -> bool {
        let line = self.text.line_of(self.selection.head);
        let row = self.rows.row(self.rows.row_of(line));
        self.compared && self.rows.mode() == Mode::Changed && !matches!(row, Some(Row::Fold(_)))
    }

    /// The line the cursor was seen in never goes into a fold, as it would
    /// when its change is taken back.
    fn keep_in_sight(&mut self, in_sight: bool) {
        if in_sight {
            self.rows.open(self.text.line_of(self.selection.head));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEIGHTS: Heights = Heights {
        row: 20.0,
        view: 200.0,
    };

    fn numbered(lines: Range<usize>) -> String {
        lines.map(|n| format!("line {n};\n")).collect()
    }

    fn open(base: &str, text: &str, mode: Mode) -> Open {
        let mut open = Open::new(Text::new(base), Text::new(text), mode);
        let changes = diff::compare(open.base(), open.text());
        assert!(open.wants_comparison());
        assert!(open.compared(open.text().version(), changes));
        assert!(!open.wants_comparison());
        open
    }

    fn arrive(open: &mut Open, text: &str) {
        let arrived = Arrived::new(open.base(), open.left(), &Text::new(text));
        assert!(open.arrived(arrived));
    }

    /// The text of the line at the top, and the pixels of it above the edge.
    fn top(open: &Open) -> (String, f64) {
        let (row, above) = open.place().at(open.rows(), HEIGHTS);
        let (text, line) = match open.rows().row(row).unwrap() {
            Row::Same { current, .. } | Row::Added { current, .. } => (open.text(), current),
            Row::Removed { base, .. } => (open.base(), base),
            Row::Fold(lines) => (open.text(), lines.start),
        };
        (text.slice(text.line(line)).into_owned(), above)
    }

    fn selected(open: &Open) -> String {
        open.text().slice(open.selection().bytes()).into_owned()
    }

    /// At line 150, with line 160 selected, 5 pixels into a row.
    fn reading(mode: Mode) -> Open {
        // All of it is new, so that no fold hides a line.
        let mut open = open("", &numbered(0..200), mode);
        open.scroll_to(HEIGHTS, 150.0 * 20.0 + 5.0);
        let line = open.text().line(160);
        open.select(Selection {
            anchor: line.end,
            head: line.start,
        });
        assert_eq!(top(&open), ("line 150;".to_owned(), 5.0));
        open
    }

    #[test]
    fn a_file_written_in_two_steps_gives_the_person_their_place_back() {
        for mode in [Mode::Changed, Mode::Whole] {
            for short in ["", "line 0;\n", "line 0;\nline 1;\nli"] {
                let mut open = reading(mode);
                arrive(&mut open, short);
                // A trackpad that still glides, with nowhere to go.
                open.scroll(HEIGHTS, 3.0);
                open.scroll(HEIGHTS, 0.0);
                let long = "// New.\n".to_owned() + &numbered(0..200);
                arrive(&mut open, &long);
                assert_eq!(top(&open), ("line 150;".to_owned(), 5.0), "{short:?}");
                assert_eq!(selected(&open), "line 160;");
                let Selection { anchor, head } = open.selection();
                assert!(head < anchor, "it was drawn upwards");
            }
        }
    }

    #[test]
    fn a_real_move_in_the_short_moment_counts() {
        let mut open = reading(Mode::Whole);
        arrive(&mut open, &numbered(0..30));
        open.scroll(HEIGHTS, -40.0);
        let there = top(&open);
        assert_eq!(there, ("line 18;".to_owned(), 0.0));
        arrive(&mut open, &numbered(0..200));
        assert_eq!(top(&open), there);
    }

    #[test]
    fn lines_an_agent_puts_in_at_the_top_stay_above_a_file_just_opened() {
        let base = numbered(0..100);
        let ferry = base.replace("line 1;", "ferry");
        // The second starts with a line that was taken out, and comes back.
        for (text, new) in [(&ferry, &ferry), (&numbered(1..100), &base)] {
            for mode in [Mode::Changed, Mode::Whole] {
                let mut open = open(&base, text, mode);
                // So that there is more than the view shows.
                open.unfold(50);
                let before = top(&open);
                assert_eq!(before.1, 0.0);
                arrive(&mut open, &("a\nb\n".to_owned() + new));
                assert_eq!(top(&open), before);
            }
        }
    }

    #[test]
    fn an_answer_for_another_text_changes_nothing() {
        let mut open = reading(Mode::Whole);
        let version = open.text().version();
        let late = Arrived::new(open.base(), open.left(), &Text::new("late\n"));
        let end = open.text().end();
        open.edit(&[(end..end, "typed")], open.selection());
        assert!(!open.arrived(late));
        assert!(!open.compared(version, Vec::new()));
        assert!(open.text().chunks().collect::<String>().ends_with("typed"));
        assert_eq!(open.rows().count_rows(), 201);
    }

    #[test]
    fn a_line_typed_in_never_goes_into_a_fold() {
        let text = numbered(0..100);
        let mut open = open(&text, &text.replace("line 10;", "ferry"), Mode::Changed);
        let hidden = |open: &Open, line: usize| {
            let row = open.rows().row(open.rows().row_of(line));
            matches!(row, Some(Row::Fold(_)))
        };
        open.unfold(50);
        assert!(!hidden(&open, 10) && hidden(&open, 0));
        // Its change is taken back, and it is beside a closed fold.
        let line = open.text().line(10);
        let cursor = |at| Selection {
            anchor: at,
            head: at,
        };
        open.edit(&[(line.clone(), "line 10;")], cursor(line.start));
        assert!(open.rows().changes().is_empty());
        assert!(!hidden(&open, 10));
        // Nor when the program that wrote it takes it back.
        let mut open = self::open(&text, &text.replace("line 30;", "ferry"), Mode::Changed);
        open.select(cursor(open.text().start_of(30)));
        arrive(&mut open, "");
        arrive(&mut open, &text);
        assert!(!hidden(&open, 30));
        // A cursor nobody put there opens nothing.
        let mut open = self::open(&text, &text.replace("line 30;", "ferry"), Mode::Changed);
        arrive(&mut open, "");
        arrive(&mut open, &text);
        assert_eq!(open.rows().row(0), Some(Row::Fold(0..100)));
    }

    #[test]
    fn typing_before_the_first_comparison_only_counts_lines() {
        let text = numbered(0..10);
        let mut open = Open::new(Text::new(""), Text::new(&text), Mode::Whole);
        open.edit(&[(0..0, "a\nb\n")], Selection::default());
        assert_eq!(open.rows().count_rows(), 12);
        assert!(open.wants_comparison());
    }
}
