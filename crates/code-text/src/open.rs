//! The file that is open: its text, what changed in it, and where the person
//! is.
//!
//! Every edit goes through here, so the rows, the reader's place and the
//! cursor always speak of the same text.

use std::ops::Range;

use crate::{
    colour::Language,
    coloured::Coloured,
    diff,
    place::{Heights, Place},
    rows::{Hunk, Mode, Row, Rows},
    text::{Edited, Selection, Text},
};

/// One open file.
#[derive(Debug)]
pub struct Open {
    language: Option<Language>,
    /// Empty as long as it is not known.
    base: Text,
    knows_base: bool,
    text: Text,
    /// Those of the base text are for the lines taken out. `None` in a
    /// language without colours, and as long as there is no base.
    base_colours: Option<Coloured>,
    colours: Option<Coloured>,
    /// Until the first comparison these show every line, as nobody knows yet
    /// which of them are to be folded away.
    rows: Rows,
    mode: Mode,
    place: Place,
    selection: Selection,
    /// The person has put the cursor where it is.
    placed: bool,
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
    colours: Option<Coloured>,
    place: Place,
    selection: Selection,
    /// The line of the cursor was not folded away.
    in_sight: bool,
}

/// A new text of the file from the disk, prepared in the background.
#[derive(Debug)]
pub struct Arrived {
    edited: Edited,
    /// The version of the base text and the changes from it, if it is known.
    compared: Option<(u64, Vec<Hunk>)>,
}

impl Arrived {
    /// Compare a text with what it is to replace, [`Open::left`], and with the
    /// base, [`Open::known_base`]. This belongs in the background, and never beside another
    /// comparison for the same file: [`Open::arrived`] knows the text it was
    /// made from, but not which of two answers for that text is the newer one.
    pub fn new(base: Option<&Text>, left: &Text, text: &Text) -> Self {
        Self {
            edited: diff::between(left, text),
            compared: base.map(|base| (base.version(), diff::compare(base, text))),
        }
    }
}

/// Another base text for the file, as after a commit, prepared in the
/// background.
#[derive(Debug)]
pub struct Rebased {
    edited: Edited,
    /// The version of the current text that `changes` are of.
    text: u64,
    changes: Vec<Hunk>,
}

impl Rebased {
    /// Compare a base text with the one it is to replace and with the current
    /// text. This belongs in the background, as [`Arrived::new`] does.
    pub fn new(before: &Text, base: &Text, text: &Text) -> Self {
        Self {
            edited: diff::between(before, base),
            text: text.version(),
            changes: diff::compare(base, text),
        }
    }
}

impl Open {
    /// Show a file from its first row on. Its changes come through
    /// [`Open::compared`], at once or later. Until then every line is shown.
    ///
    /// Without a base text, that is as long as nobody knows it, nothing is
    /// compared. It then comes through [`Open::set_base`].
    pub fn new(language: Option<Language>, base: Option<Text>, text: Text, mode: Mode) -> Self {
        let knows_base = base.is_some();
        let base = base.unwrap_or_else(|| Text::new(""));
        Self {
            base_colours: language
                .filter(|_| knows_base)
                .map(|language| Coloured::new(language, &base)),
            language,
            knows_base,
            colours: language.map(|language| Coloured::new(language, &text)),
            rows: Rows::new(Mode::Whole, Vec::new(), text.lines()),
            mode,
            base,
            text,
            place: Place::default(),
            selection: Selection::default(),
            placed: false,
            left: None,
            compared: false,
            settled: false,
        }
    }

    /// The text the changes are counted from. Empty as long as it is not known.
    pub fn base(&self) -> &Text {
        &self.base
    }

    /// The same, or `None` as long as it is not known.
    pub fn known_base(&self) -> Option<&Text> {
        self.knows_base.then_some(&self.base)
    }

    /// The versions of the base text and of the text as it is now. An answer
    /// that was made from both is out of date once one of them is another.
    pub fn versions(&self) -> (u64, u64) {
        (self.base.version(), self.text.version())
    }

    /// The text as it is now.
    pub fn text(&self) -> &Text {
        &self.text
    }

    /// The colours and names of the base text.
    pub fn base_colours(&self) -> Option<&Coloured> {
        self.base_colours.as_ref()
    }

    /// The colours and names of the text as it is now. As soon as they want
    /// reading, the background does that, for [`Open::coloured`].
    pub fn colours(&self) -> Option<&Coloured> {
        self.colours.as_ref()
    }

    /// Take the colours of either text from the background. Returns `false`
    /// if they are of another text by now.
    pub fn coloured(&mut self, read: &Coloured) -> bool {
        // Both can be the same text, and then both take them.
        let mut taken = false;
        for colours in [&mut self.colours, &mut self.base_colours]
            .into_iter()
            .flatten()
        {
            taken |= colours.take(read);
        }
        taken
    }

    /// How the file is shown, or will be once it is compared.
    pub fn mode(&self) -> Mode {
        self.mode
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

    /// Whether the changes are known. Until the first comparison there seem to
    /// be none.
    pub fn is_compared(&self) -> bool {
        self.compared
    }

    /// Whether the text is to be compared with its base in the background,
    /// for [`Open::compared`]. Not without a base. Never more than once at a time: the next time
    /// starts after an answer, also after one that came too late.
    pub fn wants_comparison(&self) -> bool {
        self.knows_base && !self.settled
    }

    /// Take the changes between the two whole texts of these versions, from
    /// [`Open::versions`]. Returns `false` if one of them is another by now.
    ///
    /// The first ones can put many lines taken out above a cursor that is in
    /// the view, which then goes along with it. No later ones scroll.
    pub fn compared(&mut self, heights: Heights, versions: (u64, u64), changes: Vec<Hunk>) -> bool {
        if versions != self.versions() {
            return false;
        }
        let in_sight = self.cursor_in_sight();
        self.show_changes(heights, changes, in_sight);
        true
    }

    /// Take the base text of a file that was opened without one. It is then to
    /// be compared. A later one comes through [`Open::rebased`].
    pub fn set_base(&mut self, base: Text) {
        debug_assert!(!self.knows_base, "a known base is only replaced");
        let colours = |language| Coloured::new(language, &base);
        self.base_colours = self.language.map(colours);
        (self.base, self.knows_base) = (base, true);
        // The place in there was taken without a base.
        self.left = None;
    }

    /// Put another base text in the place of the one there is, together with
    /// the changes from it. The person stays at the line they read. If it was
    /// taken out and the new base does not have it either, they stay at what
    /// stands in its place.
    ///
    /// Returns what became of the old base, for places in it that are kept
    /// elsewhere, or `None` if one of the two texts is another by now.
    pub fn rebased(&mut self, heights: Heights, rebased: Rebased) -> Option<Edited> {
        let Rebased {
            edited,
            text,
            changes,
        } = rebased;
        if (edited.before().version(), text) != self.versions() {
            return None;
        }
        let in_sight = self.cursor_in_sight();
        if self.compared {
            self.place.settle(&self.rows, heights);
            self.place.hold(&self.rows, heights);
        }
        self.left = None;
        self.place.follow_base(&self.rows, &edited);
        if let Some(colours) = &mut self.base_colours {
            colours.follow(&edited);
        }
        self.base = edited.after().clone();
        self.rows.follow_base(&edited);
        self.show_changes(heights, changes, in_sight);
        Some(edited)
    }

    /// Edit the text for the person, as [`Text::edit`] does, and put the
    /// cursor where they are then.
    pub fn edit(
        &mut self,
        heights: Heights,
        edits: &[(Range<usize>, &str)],
        selection: Selection,
    ) -> Edited {
        self.place.settle(&self.rows, heights);
        self.place.hold(&self.rows, heights);
        let edited = self.text.edit(edits);
        if let Some(colours) = &mut self.colours {
            colours.follow(&edited);
        }
        self.place.follow(self.rows.mode(), &edited);
        self.selection = selection;
        self.placed = true;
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
    /// moved to another text since [`Open::left`] was asked, or if there is
    /// another base text by now.
    pub fn arrived(&mut self, heights: Heights, arrived: Arrived) -> bool {
        let Arrived { edited, compared } = arrived;
        let base = compared.as_ref().map(|(base, _)| *base);
        if edited.before().version() != self.left().version()
            || base != self.known_base().map(Text::version)
        {
            return false;
        }
        let left = self.left.take().unwrap_or_else(|| {
            self.place.settle(&self.rows, heights);
            self.place.hold(&self.rows, heights);
            Left {
                text: self.text.clone(),
                colours: self.colours.clone(),
                place: self.place,
                selection: self.selection,
                in_sight: self.cursor_in_sight(),
            }
        });
        let in_sight = left.in_sight;
        self.place = left.place;
        self.place.follow(self.rows.mode(), &edited);
        self.selection = left.selection.follow(&edited);
        self.colours.clone_from(&left.colours);
        if let Some(colours) = &mut self.colours {
            colours.follow(&edited);
        }
        if !edited.is_nothing() {
            self.left = Some(left);
        }
        let longer = edited.after().lines() as isize - self.text.lines() as isize;
        self.text = edited.after().clone();
        match compared {
            Some((_, changes)) => self.take_changes(changes, longer, in_sight),
            None => self.rows.replace(0..0, Vec::new(), longer),
        }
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

    /// Start the view at the first row, whatever comes to stand on it.
    pub fn scroll_to_start(&mut self) {
        self.place = Place::default();
        self.left = None;
    }

    /// Bring a row into sight.
    pub fn show(&mut self, heights: Heights, row: usize) {
        let before = self.place;
        self.place.show(&self.rows, heights, row);
        self.left_from(before);
    }

    /// Select something, or put the cursor somewhere.
    pub fn select(&mut self, heights: Heights, selection: Selection) {
        self.place.settle(&self.rows, heights);
        self.selection = selection;
        self.placed = true;
        self.left = None;
    }

    /// Show the file the other way.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        if self.compared {
            self.rows.set_mode(mode);
        }
    }

    /// Open the fold that hides a line, if one does.
    pub fn unfold(&mut self, line: usize) {
        if self.compared {
            self.rows.open(line);
        }
    }

    /// Take all changes of a text that is still the same one.
    fn show_changes(&mut self, heights: Heights, changes: Vec<Hunk>, in_sight: bool) {
        let keep = !self.compared && self.placed && self.cursor_in_view(heights);
        self.take_changes(changes, 0, in_sight);
        if keep && !self.cursor_in_view(heights) {
            self.place.show(&self.rows, heights, self.cursor_row());
        }
    }

    /// Put all changes of the text in the place of those there are. It is
    /// `longer` by some lines than the one the rows are of.
    fn take_changes(&mut self, changes: Vec<Hunk>, longer: isize, in_sight: bool) {
        let all = 0..self.rows.changes().len();
        self.rows.replace(all, changes, longer);
        self.rows.set_mode(self.mode);
        self.place.find_in_base(&self.rows);
        self.keep_in_sight(in_sight);
        (self.compared, self.settled) = (true, true);
    }

    fn left_from(&mut self, before: Place) {
        if self.place != before {
            self.left = None;
        }
    }

    fn cursor_row(&self) -> usize {
        self.rows.row_of(self.text.line_of(self.selection.head))
    }

    fn cursor_in_view(&self, heights: Heights) -> bool {
        self.place.sees(&self.rows, heights, self.cursor_row())
    }

    fn cursor_in_sight(&self) -> bool {
        let row = self.rows.row(self.cursor_row());
        self.placed && self.mode == Mode::Changed && !matches!(row, Some(Row::Fold(_)))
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
    use std::sync::atomic::AtomicBool;

    use super::*;

    const HEIGHTS: Heights = Heights {
        row: 20.0,
        fold: 20.0,
        head: 0.0,
        below: 0.0,
        foot: 0.0,
        view: 200.0,
    };

    fn numbered(lines: Range<usize>) -> String {
        lines.map(|n| format!("line {n};\n")).collect()
    }

    fn open(base: &str, text: &str, mode: Mode) -> Open {
        let mut open = Open::new(None, Some(Text::new(base)), Text::new(text), mode);
        let changes = diff::compare(open.base(), open.text());
        assert!(open.wants_comparison());
        assert!(open.compared(HEIGHTS, open.versions(), changes));
        assert!(!open.wants_comparison());
        open
    }

    fn arrive(open: &mut Open, text: &str) {
        let arrived = Arrived::new(open.known_base(), open.left(), &Text::new(text));
        assert!(open.arrived(HEIGHTS, arrived));
    }

    fn rebase(open: &mut Open, base: &str) -> Edited {
        let rebased = Rebased::new(open.base(), &Text::new(base), open.text());
        open.rebased(HEIGHTS, rebased).unwrap()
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
        let head = line.start;
        open.select(
            HEIGHTS,
            Selection {
                anchor: line.end,
                head,
            },
        );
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

    /// So does a click or a letter: it is meant for what is in sight.
    #[test]
    fn a_click_in_the_short_moment_keeps_what_is_in_sight() {
        for types in [false, true] {
            let mut open = reading(Mode::Whole);
            arrive(&mut open, &numbered(0..30));
            assert_eq!(top(&open), ("line 20;".to_owned(), 0.0));
            let at = open.text().line(25).end;
            let cursor = Selection {
                anchor: at,
                head: at,
            };
            if types {
                open.edit(HEIGHTS, &[(at..at, "x")], cursor);
            } else {
                open.select(HEIGHTS, cursor);
            }
            arrive(&mut open, &numbered(0..200));
            assert_eq!(top(&open), ("line 20;".to_owned(), 0.0));
        }
    }

    /// A line taken out is not shown in the whole file: the line in its place
    /// is what the person sees when they click or a program writes the file.
    #[test]
    fn the_line_in_sight_where_one_was_taken_out_stays_there() {
        let text = numbered(1..100);
        for clicks in [true, false] {
            let mut open = open(&numbered(0..100), &text, Mode::Changed);
            open.scroll_to(HEIGHTS, 0.0);
            // A look at the whole file and back changes nothing.
            for _ in 0..2 {
                open.set_mode(Mode::Changed);
                assert_eq!(top(&open).0, "line 0;");
                open.set_mode(Mode::Whole);
                assert_eq!(top(&open), ("line 1;".to_owned(), 0.0));
            }
            if clicks {
                open.select(HEIGHTS, Selection::default());
            }
            arrive(&mut open, &("a\nb\n".to_owned() + &text));
            assert_eq!(top(&open), ("line 1;".to_owned(), 0.0));
        }
    }

    #[test]
    fn a_cursor_in_the_view_stays_in_it_when_the_first_changes_come() {
        let base = numbered(0..100);
        let text = numbered(20..100) + &"ferry\n".repeat(100);
        for (clicks, scrolls) in [(true, false), (true, true), (false, false)] {
            let base = Some(Text::new(&base));
            let mut open = Open::new(None, base, Text::new(&text), Mode::Changed);
            if clicks {
                let at = open.text().start_of(2);
                let cursor = Selection {
                    anchor: at,
                    head: at,
                };
                open.select(HEIGHTS, cursor);
            }
            if scrolls {
                open.scroll_to(HEIGHTS, 120.0 * 20.0);
            }
            let changes = diff::compare(open.base(), open.text());
            assert!(open.compared(HEIGHTS, open.versions(), changes));
            // The twenty lines taken out stand above it now.
            assert_eq!(open.rows().row_of(2), 22);
            let sees = open.place().sees(open.rows(), HEIGHTS, 22);
            assert_eq!(sees, clicks && !scrolls);
            if scrolls {
                assert_eq!(top(&open), ("ferry".to_owned(), 0.0));
            } else if !clicks {
                assert_eq!(open.place().at(open.rows(), HEIGHTS), (0, 0.0));
            }
        }
    }

    #[test]
    fn every_line_is_shown_until_the_file_is_compared() {
        let base = numbered(0..100);
        let text = base.replace("line 50;", "ferry");
        let hidden = |open: &Open, line: usize| {
            let row = open.rows().row(open.rows().row_of(line));
            matches!(row, Some(Row::Fold(_)))
        };
        let compare = |open: &mut Open| {
            let changes = diff::compare(open.base(), open.text());
            assert!(open.compared(HEIGHTS, open.versions(), changes));
        };
        let opened = || {
            let base = Some(Text::new(&base));
            Open::new(None, base, Text::new(&text), Mode::Changed)
        };

        let mut open = opened();
        assert_eq!(open.rows().count_rows(), 100);
        assert_eq!(
            open.rows().row(0),
            Some(Row::Same {
                base: 0,
                current: 0
            })
        );
        compare(&mut open);
        assert_eq!(open.place().at(open.rows(), HEIGHTS), (0, 0.0));
        assert_eq!(open.rows().row(0), Some(Row::Fold(0..47)));

        // Someone typed already: they go on in a line they see.
        let mut open = opened();
        let at = open.text().line(10).end;
        let cursor = Selection {
            anchor: at,
            head: at,
        };
        open.edit(HEIGHTS, &[(at..at, "x")], cursor);
        open.select(HEIGHTS, Selection::default());
        compare(&mut open);
        assert!(!hidden(&open, 0) && !hidden(&open, 10) && hidden(&open, 80));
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
        let versions = open.versions();
        let late = Arrived::new(open.known_base(), open.left(), &Text::new("late\n"));
        let end = open.text().end();
        open.edit(HEIGHTS, &[(end..end, "typed")], open.selection());
        assert!(!open.arrived(HEIGHTS, late));
        assert!(!open.compared(HEIGHTS, versions, Vec::new()));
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
        open.edit(HEIGHTS, &[(line.clone(), "line 10;")], cursor(line.start));
        assert!(open.rows().changes().is_empty());
        assert!(!hidden(&open, 10));
        // Nor when the program that wrote it takes it back.
        let mut open = self::open(&text, &text.replace("line 30;", "ferry"), Mode::Changed);
        open.select(HEIGHTS, cursor(open.text().start_of(30)));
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
    fn colours_stay_while_a_file_is_short_for_a_moment() {
        let text = "fn a() {\n    b();\n}\n";
        let new = |text: &str| Text::new(text);
        let mut open = Open::new(Some(Language::Rust), Some(new("")), new(text), Mode::Whole);
        let read = |colours: Option<&Coloured>| colours?.read(&AtomicBool::new(false));
        let colours = read(open.colours()).unwrap();
        assert!(open.coloured(&colours));
        let colours = read(open.base_colours()).unwrap();
        assert!(open.coloured(&colours));
        assert!(!open.base_colours().unwrap().wants_reading());
        // One answer is for both where nothing has changed.
        let both = new(text);
        let mut same = Open::new(Some(Language::Rust), Some(both.clone()), both, Mode::Whole);
        let colours = read(same.colours()).unwrap();
        assert!(same.coloured(&colours));
        assert!(!same.base_colours().unwrap().wants_reading());

        arrive(&mut open, "");
        let late = read(open.colours()).unwrap();
        arrive(&mut open, &("\n".to_owned() + text));
        assert!(!open.coloured(&late));
        // Before the background has read the last text.
        let colours = open.colours().unwrap();
        assert_eq!(colours.text_of(colours.around(2).unwrap()), "a");
    }

    #[test]
    fn typing_before_the_first_comparison_only_counts_lines() {
        let text = numbered(0..10);
        for base in [None, Some(Text::new(""))] {
            let is_known = base.is_some();
            let mut open = Open::new(None, base, Text::new(&text), Mode::Whole);
            open.edit(HEIGHTS, &[(0..0, "a\nb\n")], Selection::default());
            assert_eq!(open.rows().count_rows(), 12);
            assert_eq!(open.wants_comparison(), is_known);
        }
    }

    #[test]
    fn without_a_base_nothing_is_compared_until_there_is_one() {
        let (base, text) = (numbered(0..100), numbered(0..90));
        let mut open = Open::new(None, None, Text::new(&text), Mode::Changed);
        // What was changed and what a program puts in is shown like the rest.
        arrive(&mut open, &numbered(0..100).replace("line 50;", "ferry"));
        assert_eq!(open.rows().count_rows(), 100);
        assert!(!open.is_compared() && !open.wants_comparison());
        assert_eq!((open.known_base().is_none(), open.base().end()), (true, 0));

        open.scroll_to(HEIGHTS, 40.0);
        let late = Arrived::new(open.known_base(), open.left(), &Text::new("late\n"));
        open.set_base(Text::new(&base));
        assert!(!open.arrived(HEIGHTS, late), "made without the base");
        assert!(open.wants_comparison() && !open.is_compared());
        let changes = diff::compare(open.base(), open.text());
        assert_eq!(changes.len(), 1);
        assert!(open.compared(HEIGHTS, open.versions(), changes));
        assert_eq!(open.rows().row(0), Some(Row::Fold(0..47)));
    }

    /// Lines 20 and 80 are other ones, and line 50 is taken out.
    fn three_changes() -> (String, String, Open) {
        let base = numbered(0..100);
        let first = base.replace("line 20;", "ferry");
        let text = first.replace("line 50;\n", "").replace("line 80;", "quay");
        let open = open(&base, &text, Mode::Changed);
        (first, text, open)
    }

    #[test]
    fn a_line_stays_when_what_is_above_it_becomes_part_of_the_base() {
        let (first, text, mut open) = three_changes();
        for (base, wanted) in [
            // It is still a line taken out, then it was never there.
            (
                &first,
                Row::Removed {
                    change: 0,
                    base: 50,
                },
            ),
            (&text, Row::Fold(0..99)),
        ] {
            let row = open.rows().row_of_removed(50).unwrap();
            open.scroll_to(HEIGHTS, row as f64 * 20.0 + 5.0);
            assert_eq!(open.place().at(open.rows(), HEIGHTS), (row, 5.0));
            rebase(&mut open, base);
            let changes = diff::compare(open.base(), open.text());
            assert_eq!(open.rows().changes(), changes);
            let (row, _) = open.place().at(open.rows(), HEIGHTS);
            assert_eq!(open.rows().row(row), Some(wanted));
        }
    }

    #[test]
    fn a_line_that_was_clicked_never_goes_into_a_fold_with_another_base() {
        for clicks in [true, false] {
            let (_, text, mut open) = three_changes();
            let at = open.text().start_of(20);
            let cursor = Selection {
                anchor: at,
                head: at,
            };
            if clicks {
                open.select(HEIGHTS, cursor);
            }
            rebase(&mut open, &text);
            let row = open.rows().row(open.rows().row_of(20));
            assert_eq!(matches!(row, Some(Row::Fold(_))), !clicks);
        }
    }

    #[test]
    fn an_answer_with_another_base_or_for_an_old_one_changes_nothing() {
        let (first, text, mut open) = three_changes();
        let new = Text::new(&first);
        let late = Arrived::new(open.known_base(), open.left(), &Text::new("late\n"));
        let versions = open.versions();
        let [once, twice] = [(); 2].map(|()| Rebased::new(open.base(), &new, open.text()));
        assert!(open.rebased(HEIGHTS, once).is_some());
        assert!(!open.arrived(HEIGHTS, late));
        assert!(!open.compared(HEIGHTS, versions, Vec::new()));
        assert!(open.rebased(HEIGHTS, twice).is_none(), "of the old base");
        let typed = Rebased::new(open.base(), &Text::new(&text), open.text());
        open.edit(HEIGHTS, &[(0..0, "x")], Selection::default());
        assert!(open.rebased(HEIGHTS, typed).is_none(), "of the old text");
        assert_eq!(open.base().version(), new.version());
    }
}
