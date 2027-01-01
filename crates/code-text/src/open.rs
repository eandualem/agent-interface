//! The file that is open: its text, what changed in it, and where the person
//! is.
//!
//! Every edit goes through here, so the rows, the reader's place and the
//! cursor always speak of the same text.

use std::{ops::Range, sync::Arc};

use crate::{
    colour::Language,
    coloured::Coloured,
    diff,
    motion::{self, Aimed, Motion},
    pairs::Pairs,
    place::{Heights, Place},
    rows::{Hunk, Mode, Row, Rows, Wrapped},
    syntax::Syntax,
    text::{Edited, Selection, Text},
    undo::{Steps, Typed, Unmade},
    walk::{
        End, Part, Walk,
        sight::{Kept, Sight},
    },
    wraps::{Room, Side, Wraps},
};

/// One open file.
#[derive(Debug)]
pub struct Open {
    language: Option<Language>,
    base: Text,
    text: Text,
    /// Those of the base text are for the lines taken out. `None` in a
    /// language without colours.
    base_colours: Option<Coloured>,
    colours: Option<Coloured>,
    /// Until the first comparison these show every line, as nobody knows yet
    /// which of them are to be folded away.
    rows: Rows,
    mode: Mode,
    /// What lines are broken for. This is the only one there is, for the place
    /// as for the drawing. `None` where no line is broken.
    room: Option<Room>,
    /// Both texts and the room that the screen lines were counted for last.
    counted: Option<([u64; 2], Room)>,
    end: End,
    sight: Kept,
    place: Place,
    selection: Selection,
    /// What the last motion left to the next one, until the person does
    /// something else.
    aimed: Aimed,
    steps: Steps,
    pairs: Pairs,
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
    /// What the steps are taken back past: one change for all lines that
    /// changed together.
    for_steps: Edited,
    /// What the place, the selection and the colours go by: a change at each
    /// place. Both lead from the same text to the same one.
    for_places: Edited,
    changes: Vec<Hunk>,
}

impl Arrived {
    /// Compare a text with what it is to replace, [`Open::left`], and with the
    /// base. This belongs in the background, and never beside another
    /// comparison for the same file: [`Open::arrived`] knows the text it was
    /// made from, but not which of two answers for that text is the newer one.
    pub fn new(base: &Text, left: &Text, text: &Text) -> Self {
        let (for_steps, for_places) = diff::between(left, text);
        Self {
            for_steps,
            for_places,
            changes: diff::compare(base, text),
        }
    }
}

/// What the background is to count, from [`Open::wants_counting`]: the screen
/// lines that every line of both texts takes.
#[derive(Clone, Debug)]
pub struct Counting {
    base: Text,
    text: Text,
    room: Room,
    /// Those of the base text, if they are counted.
    of_base: Option<Arc<Wraps>>,
}

/// The screen lines, for [`Open::counted`].
#[derive(Debug)]
pub struct Counted {
    /// The versions of the base and the text.
    texts: [u64; 2],
    room: Room,
    screen_lines: Wrapped,
}

impl Counting {
    /// Count them. This looks at all of both texts.
    pub fn count(self) -> Counted {
        let texts = [self.base.version(), self.text.version()];
        let count = |text: &Text| Arc::new(Wraps::new(text, &self.room));
        let base = self.of_base.unwrap_or_else(|| count(&self.base));
        let current = count(&self.text);
        Counted {
            texts,
            screen_lines: Wrapped { base, current },
            room: self.room,
        }
    }
}

impl Open {
    /// Show a file from its first row on. Its changes come through
    /// [`Open::compared`], at once or later. Until then every line is shown.
    pub fn new(language: Option<Language>, base: Text, text: Text, mode: Mode) -> Self {
        let selection = Selection::default().within(&text);
        Self {
            language,
            base_colours: language.map(|language| Coloured::new(language, &base)),
            colours: language.map(|language| Coloured::new(language, &text)),
            rows: Rows::new(Mode::Whole, Vec::new(), text.lines()),
            mode,
            room: None,
            counted: None,
            end: End::default(),
            sight: Kept::default(),
            base,
            text,
            place: Place::default(),
            selection,
            aimed: Aimed::default(),
            steps: Steps::default(),
            pairs: Pairs::default(),
            placed: false,
            left: None,
            compared: false,
            settled: false,
        }
    }

    /// Leave the file: what stays of it, for [`Open::resume`].
    pub(crate) fn leave(self) -> (Text, Steps, Selection) {
        (self.text, self.steps, self.selection)
    }

    /// Go on where a file was left that had this text.
    pub(crate) fn resume(self, steps: Steps, selection: Selection) -> Self {
        Self {
            steps,
            selection,
            placed: true,
            ..self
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

    /// The colours and names of the base text.
    pub fn base_colours(&self) -> Option<&Coloured> {
        self.base_colours.as_ref()
    }

    /// The colours and names of the text as it is now. As soon as they want
    /// reading, the background does that, for [`Open::coloured`].
    pub fn colours(&self) -> Option<&Coloured> {
        self.colours.as_ref()
    }

    /// What the commands ask about the text as it is now.
    pub fn syntax(&self) -> Syntax<'_> {
        Syntax::new(self.language, self.colours.as_ref())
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

    /// Its screen lines, as a view of these heights has them.
    pub fn walk(&self, heights: Heights) -> Walk<'_> {
        Walk {
            rows: &self.rows,
            base: &self.base,
            text: &self.text,
            room: self.room.as_ref(),
            heights,
            end: Some(&self.end),
        }
    }

    /// What is in a view of these heights. Those who ask for the same one get
    /// what was found for the first of them.
    pub fn sight(&self, heights: Heights) -> Arc<Sight> {
        self.sight.of(&self.walk(heights), &self.place)
    }

    /// Break lines that have more columns than this, or none. What is read
    /// stays at the top. The thumb goes by the lines, or by what was counted
    /// for another room, until the background has counted again.
    pub fn set_room(&mut self, room: Option<Room>) {
        match (&self.room, &room) {
            (None, None) => return,
            (Some(before), Some(room)) if before.is(room) => return,
            (Some(_), Some(_)) => {}
            (None, Some(_)) => self.rows.wrap(Some(Wrapped::default())),
            (Some(_), None) => {
                self.rows.wrap(None);
                self.counted = None;
            }
        }
        self.room = room;
    }

    /// What is to be counted in the background, for [`Open::counted`]. As with
    /// [`Open::wants_comparison`], never more than once at a time.
    pub fn wants_counting(&self) -> Option<Counting> {
        let room = self.room.as_ref()?;
        let (texts, same_room) = match &self.counted {
            Some((texts, counted)) => (Some(*texts), counted.is(room)),
            None => (None, false),
        };
        (!same_room || texts != Some(self.versions())).then(|| Counting {
            base: self.base.clone(),
            text: self.text.clone(),
            room: room.clone(),
            of_base: self.rows.wrapped_base().filter(|_| same_room),
        })
    }

    /// The versions of the base and the text.
    fn versions(&self) -> [u64; 2] {
        [self.base.version(), self.text.version()]
    }

    /// Take the screen lines that were counted. Returns `false` if they are of
    /// another text, base or room by now.
    pub fn counted(&mut self, counted: Counted) -> bool {
        let Counted {
            texts,
            room,
            screen_lines,
        } = counted;
        let is_room = self.room.as_ref().is_some_and(|now| now.is(&room));
        if texts != self.versions() || !is_room {
            return false;
        }
        self.rows.wrap(Some(screen_lines));
        self.counted = Some((texts, room));
        true
    }

    /// What is selected, and the cursor.
    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// The brackets and quotes that closed themselves around the cursor.
    pub fn pairs(&self) -> &Pairs {
        &self.pairs
    }

    /// Whether the changes are known. Until the first comparison there seem to
    /// be none.
    pub fn is_compared(&self) -> bool {
        self.compared
    }

    /// Whether the text is to be compared with its base in the background,
    /// for [`Open::compared`]. Never more than once at a time: the next time
    /// starts after an answer, also after one that came too late.
    pub fn wants_comparison(&self) -> bool {
        !self.settled
    }

    /// Take the changes of the whole text of a version. Returns `false` if
    /// the text is another one by now.
    ///
    /// The first ones can put many lines taken out above a cursor that is in
    /// the view, which then goes along with it. No later ones scroll.
    pub fn compared(&mut self, heights: Heights, version: u64, changes: Vec<Hunk>) -> bool {
        self.count_changes(heights, version, None, changes)
    }

    /// Count the changes from another base, as after a commit. They are those of
    /// the text of this version, compared in the background. Returns `false` if
    /// the text is another one by now.
    ///
    /// The text stays as it is, with its colours, its steps, what is selected and
    /// the line at the top. Folds that were opened close, but for the one the
    /// cursor is seen in.
    pub fn rebase(
        &mut self,
        heights: Heights,
        version: u64,
        base: Text,
        changes: Vec<Hunk>,
    ) -> bool {
        self.count_changes(heights, version, Some(base), changes)
    }

    fn count_changes(
        &mut self,
        heights: Heights,
        version: u64,
        base: Option<Text>,
        changes: Vec<Hunk>,
    ) -> bool {
        if version != self.text.version() {
            return false;
        }
        let keep = !self.compared && self.placed && self.cursor_in_view(heights);
        let in_sight = self.cursor_in_sight();
        let below = base.and_then(|base| self.take_base(heights, base));
        self.take_changes(changes, 0, in_sight);
        if let Some((line, top)) = below {
            self.scroll_to(heights, self.rows.row_of(line), 0, top);
        }
        if keep && !self.cursor_in_view(heights) {
            let cursor = self.cursor_part(heights);
            self.move_place(heights, |place, walk| place.show_part(walk, cursor));
        }
        true
    }

    /// Put another text in the place of the base. Its changes are to come next.
    ///
    /// A line taken out that is at the top was one of the base there was. For
    /// that this gives the next line of the text and how far below the edge it
    /// starts, or at most the height of the view: what is there stays there.
    fn take_base(&mut self, heights: Heights, base: Text) -> Option<(usize, f64)> {
        if self.compared {
            self.hold_place(heights);
        }
        let walk = self.walk(heights);
        let (top, _) = self.place.at(&walk);
        let below = match self.rows.row(top) {
            Some(Row::Removed { change, .. }) => {
                let line = self.rows.changes()[change].current.start;
                let row = self.rows.row_of(line);
                let mut sight = self.place.in_sight(&walk);
                let found = sight.find(|(part, ..)| part.row >= row);
                Some((line, found.map_or(heights.view, |(.., top)| top)))
            }
            _ => None,
        };
        self.base_colours = self.language.map(|language| Coloured::new(language, &base));
        self.base = base;
        self.rows.forget_base();
        // The place in the text of before can be a line taken out as well.
        (self.counted, self.left) = (None, None);
        below
    }

    /// Make a change of the person, as a step they can take back.
    pub fn change(&mut self, heights: Heights, typed: &Typed) {
        if typed.edits.is_empty() {
            return self.select(heights, typed.selection);
        }
        let before = self.selection;
        let edited = self.edit(heights, &typed.edits, typed.selection);
        self.steps.record(typed, edited, before);
        self.pairs.put(typed);
    }

    /// Take the last step back. What an agent wrote since stays.
    pub fn undo(&mut self, heights: Heights) -> Result<(), Unmade> {
        let (edited, selection) = self.steps.undo(&self.text)?;
        self.take(heights, &edited, selection);
        Ok(())
    }

    /// Do the step again that was taken back last.
    pub fn redo(&mut self, heights: Heights) -> Result<(), Unmade> {
        let (edited, selection) = self.steps.redo(&self.text)?;
        self.take(heights, &edited, selection);
        Ok(())
    }

    /// End the step that letters typed now would become part of, as the person
    /// has said something about the text in between.
    pub(crate) fn end_step(&mut self) {
        self.steps.end();
    }

    /// Nothing that was done until now can be taken back or done again.
    pub(crate) fn forget_steps(&mut self) {
        self.steps = Steps::default();
    }

    /// Edit the text for the person, as [`Text::edit`] does, and put the
    /// cursor where they are then. No step comes of this: what they do goes
    /// through [`Open::change`].
    pub fn edit<S: AsRef<str>>(
        &mut self,
        heights: Heights,
        edits: &[(Range<usize>, S)],
        selection: Selection,
    ) -> Edited {
        let edited = self.text.clone().edit(edits);
        self.take(heights, &edited, selection);
        edited
    }

    /// Show the text after an edit of the one there is.
    fn take(&mut self, heights: Heights, edited: &Edited, selection: Selection) {
        self.hold_place(heights);
        self.text = edited.after().clone();
        if let Some(colours) = &mut self.colours {
            colours.follow(edited);
        }
        self.place.follow(self.rows.mode(), edited);
        self.selection = selection.within(&self.text);
        self.aimed = Aimed::default();
        self.pairs.follow(edited, self.selection.head);
        self.placed = true;
        self.left = None;
        if self.compared {
            self.settled &= diff::follow(&mut self.rows, &self.base, edited);
        } else {
            let longer = self.text.lines() as isize - edited.before().lines() as isize;
            self.rows.replace(0..0, Vec::new(), longer);
        }
        self.keep_in_sight(self.compared);
    }

    /// The text the person was in when they last moved. A new text from the
    /// disk is compared with this one.
    pub fn left(&self) -> &Text {
        self.left.as_ref().map_or(&self.text, |left| &left.text)
    }

    /// Show a new text from the disk in the place of the one there is, with all
    /// that is unsaved in it: [`Disk`](crate::unsaved::Disk) says whether it may
    /// go in. The person stays where they are. Returns `false` if they have
    /// moved to another text since [`Open::left`] was asked.
    ///
    /// One with the bytes of that text is the same one again and keeps its
    /// version, so ask [`Open::text`] for the version that is on the disk.
    pub fn arrived(&mut self, heights: Heights, arrived: Arrived) -> bool {
        let Arrived {
            for_steps,
            for_places: edited,
            changes,
        } = arrived;
        if edited.before().version() != self.left().version() {
            return false;
        }
        self.steps.arrived(&for_steps, self.left.is_some());
        let left = self.left.take().unwrap_or_else(|| {
            self.hold_place(heights);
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
        self.selection = left.selection.follow(&edited).within(edited.after());
        self.colours.clone_from(&left.colours);
        if let Some(colours) = &mut self.colours {
            colours.follow(&edited);
        }
        if !edited.is_nothing() {
            self.left = Some(left);
            self.pairs = Pairs::default();
        }
        let longer = edited.after().lines() as isize - self.text.lines() as isize;
        self.text = edited.after().clone();
        self.take_changes(changes, longer, in_sight);
        true
    }

    /// Scroll by some pixels, down if positive.
    pub fn scroll(&mut self, heights: Heights, pixels: f64) {
        if self.move_place(heights, |place, walk| place.scroll(walk, pixels)) {
            self.left = None;
        }
    }

    /// Start the view so that a row begins some pixels below its edge, or as
    /// near to that as there is text. Of a line that is broken this is the
    /// screen line that holds `byte`, which is 0 for the first one.
    pub fn scroll_to(&mut self, heights: Heights, row: usize, byte: usize, below: f64) {
        self.move_place(heights, |place, walk| {
            place.put_part(walk, walk.part(row, byte, Side::After), below);
        });
        self.left = None;
    }

    /// Start the view where it was before, in the same text.
    pub fn scroll_back(&mut self, heights: Heights, place: Place) {
        self.place = place;
        self.hold_place(heights);
        self.left = None;
    }

    /// Bring a row into sight.
    pub fn show(&mut self, heights: Heights, row: usize) {
        if self.move_place(heights, |place, walk| place.show(walk, row)) {
            self.left = None;
        }
    }

    /// Bring the cursor into sight: from less than a view away by no more than
    /// that takes, as an arrow goes from line to line, and from further away as
    /// [`Open::show`] does.
    pub fn show_cursor(&mut self, heights: Heights) {
        self.show_part(heights, self.cursor_part(heights));
    }

    /// The same for all that is selected, as far as it fits. The cursor is in sight in
    /// any case.
    pub fn show_selected(&mut self, heights: Heights) {
        let end = self.selection.bytes().end;
        let row = self.rows.row_of(self.text.line_of(end));
        let last = self.walk(heights).part(row, end, Side::Before);
        self.show_part(heights, last);
        self.show_cursor(heights);
    }

    fn show_part(&mut self, heights: Heights, part: Part) {
        let Some(top) = self.top_of_part(heights, &part) else {
            return;
        };
        if heights.shows_all(top, part.height) {
            return;
        }
        let way = if top < 0.0 {
            top
        } else {
            // In a view lower than the line, its upper edge counts.
            top.min(top + part.height - heights.view)
        };
        let moves = self.move_place(heights, |place, walk| {
            if way.abs() <= heights.view {
                place.scroll(walk, way);
            } else {
                place.show_part(walk, part);
            }
        });
        if moves {
            self.left = None;
        }
    }

    /// How far below the edge of the view a screen line starts. Of one that is
    /// further than a view away it is only said that it is. `None` in a file
    /// without a row.
    fn top_of_part(&self, heights: Heights, wanted: &Part) -> Option<f64> {
        let walk = self.walk(heights);
        let spot = self.place.spot(&walk)?;
        let order = |part: &Part| (part.row, part.bytes.start);
        let mut top = -spot.above;
        if order(wanted) < order(&spot.part) {
            for part in walk.up(spot.part) {
                top -= part.height;
                if part == *wanted || top < -heights.view {
                    break;
                }
            }
        } else {
            // Past the last one is the place below the last line feed.
            for part in walk.down(spot.part) {
                if part == *wanted || top > 2.0 * heights.view {
                    break;
                }
                top += part.height;
            }
        }
        Some(top)
    }

    /// Select something, or put the cursor somewhere.
    pub fn select(&mut self, heights: Heights, selection: Selection) {
        self.move_place(heights, Place::settle);
        self.selection = selection.within(&self.text);
        self.aimed = Aimed::default();
        self.pairs.keep_around(self.selection.head);
        self.placed = true;
        self.left = None;
    }

    /// Which screen line the cursor is on, where a line is broken right at it.
    pub fn side(&self) -> Side {
        self.aimed.side
    }

    /// Say so after [`Open::select`], for a pointer that was to the right of a
    /// break. Anything else puts the cursor on the screen line that starts
    /// there.
    pub fn set_side(&mut self, side: Side) {
        self.aimed.side = side;
    }

    /// Move the cursor. With `extend` the selection is drawn along. A fold the
    /// cursor goes into opens.
    pub fn go(&mut self, heights: Heights, motion: Motion, extend: bool) {
        let from = (self.selection, self.aimed);
        let (selection, aimed) = motion::go(&self.walk(heights), motion, from, extend);
        self.select(heights, selection);
        self.aimed = aimed;
        if self.mode == Mode::Changed {
            self.unfold(self.text.line_of(self.selection.head));
        }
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

    /// Move the place by the screen lines there are now. Returns whether it is
    /// another one.
    fn move_place(&mut self, heights: Heights, to: impl FnOnce(&mut Place, &Walk)) -> bool {
        let mut place = self.place;
        to(&mut place, &self.walk(heights));
        let moves = place != self.place;
        self.place = place;
        moves
    }

    /// Take what is in sight as the place, before the text changes.
    fn hold_place(&mut self, heights: Heights) {
        self.move_place(heights, |place, walk| {
            place.settle(walk);
            place.hold(walk);
        });
    }

    fn cursor_row(&self) -> usize {
        self.rows.row_of(self.text.line_of(self.selection.head))
    }

    /// The screen line the cursor is on, by its side: at the end of one, that is
    /// not the one below.
    fn cursor_part(&self, heights: Heights) -> Part {
        let walk = self.walk(heights);
        walk.part(self.cursor_row(), self.selection.head, self.aimed.side)
    }

    fn cursor_in_view(&self, heights: Heights) -> bool {
        let cursor = self.cursor_part(heights);
        self.place.sees_part(&self.walk(heights), &cursor)
    }

    /// The line the cursor is in. Below the last line feed it is in none, and the
    /// one above it is what they see there.
    fn cursor_line(&self) -> usize {
        let line = self.text.line_of(self.selection.head);
        line.min(self.text.lines().saturating_sub(1))
    }

    fn cursor_in_sight(&self) -> bool {
        let row = self.rows.row(self.rows.row_of(self.cursor_line()));
        self.placed && self.mode == Mode::Changed && !matches!(row, Some(Row::Fold(_)))
    }

    /// The line the cursor was seen in never goes into a fold, as it would
    /// when its change is taken back.
    fn keep_in_sight(&mut self, in_sight: bool) {
        if in_sight {
            self.rows.open(self.cursor_line());
        }
    }
}

#[cfg(test)]
mod broken;
#[cfg(test)]
mod rebased;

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
        let mut open = Open::new(None, Text::new(base), Text::new(text), mode);
        let changes = diff::compare(open.base(), open.text());
        assert!(open.wants_comparison());
        assert!(open.compared(HEIGHTS, open.text().version(), changes));
        assert!(!open.wants_comparison());
        open
    }

    fn arrive(open: &mut Open, text: &str) {
        let arrived = Arrived::new(open.base(), open.left(), &Text::new(text));
        assert!(open.arrived(HEIGHTS, arrived));
    }

    /// The text of the line at the top, and the pixels of it above the edge.
    fn top(open: &Open) -> (String, f64) {
        let (row, above) = open.place().at(&open.walk(HEIGHTS));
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
        open.scroll_to(HEIGHTS, 150, 0, -5.0);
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
            open.scroll_to(HEIGHTS, 0, 0, 0.0);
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
            let mut open = Open::new(None, Text::new(&base), Text::new(&text), Mode::Changed);
            if clicks {
                let at = open.text().start_of(2);
                let cursor = Selection {
                    anchor: at,
                    head: at,
                };
                open.select(HEIGHTS, cursor);
            }
            if scrolls {
                open.scroll_to(HEIGHTS, 120, 0, 0.0);
            }
            let changes = diff::compare(open.base(), open.text());
            let version = open.text().version();
            assert!(open.compared(HEIGHTS, version, changes));
            // The twenty lines taken out stand above it now.
            assert_eq!(open.rows().row_of(2), 22);
            let sight = open.sight(HEIGHTS);
            let sees = sight.lines.iter().any(|line| line.part.row == 22);
            assert_eq!(sees, clicks && !scrolls);
            if scrolls {
                assert_eq!(top(&open), ("ferry".to_owned(), 0.0));
            } else if !clicks {
                assert_eq!(open.place().at(&open.walk(HEIGHTS)), (0, 0.0));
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
            assert!(open.compared(HEIGHTS, open.text().version(), changes));
        };
        let opened = || Open::new(None, Text::new(&base), Text::new(&text), Mode::Changed);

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
        assert_eq!(open.place().at(&open.walk(HEIGHTS)), (0, 0.0));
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
        let version = open.text().version();
        let late = Arrived::new(open.base(), open.left(), &Text::new("late\n"));
        let end = open.text().end();
        open.edit(HEIGHTS, &[(end..end, "typed")], open.selection());
        assert!(!open.arrived(HEIGHTS, late));
        assert!(!open.compared(HEIGHTS, version, Vec::new()));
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

    /// As when a line put in at the end of the file is taken out again.
    #[test]
    fn the_last_line_never_goes_into_a_fold_above_the_cursor() {
        let text = numbered(0..100);
        let hides_last = |open: &Open| {
            let row = open.rows().row(open.rows().row_of(99));
            matches!(row, Some(Row::Fold(_)))
        };
        let end = Selection::at(text.len());
        let mut open = open(&text, &(text.clone() + "ferry\n"), Mode::Changed);
        assert!(!hides_last(&open));
        let put_in = text.len()..open.text().end();
        open.edit(HEIGHTS, &[(put_in, "")], end);
        assert!(open.rows().changes().is_empty());
        assert!(!hides_last(&open));
        // One that was folded away before opens for no program.
        let mut open = self::open(&text, &text.replace("line 10;", "ferry"), Mode::Changed);
        open.select(HEIGHTS, Selection::at(open.text().end()));
        arrive(&mut open, &text.replace("line 10;", "quay"));
        assert!(hides_last(&open));
    }

    #[test]
    fn colours_stay_while_a_file_is_short_for_a_moment() {
        let text = "fn a() {\n    b();\n}\n";
        let new = |text: &str| Text::new(text);
        let mut open = Open::new(Some(Language::Rust), new(""), new(text), Mode::Whole);
        let read = |colours: Option<&Coloured>| colours?.read(&AtomicBool::new(false));
        let colours = read(open.colours()).unwrap();
        assert!(open.coloured(&colours));
        let colours = read(open.base_colours()).unwrap();
        assert!(open.coloured(&colours));
        assert!(!open.base_colours().unwrap().wants_reading());
        // One answer is for both where nothing has changed.
        let both = new(text);
        let mut same = Open::new(Some(Language::Rust), both.clone(), both, Mode::Whole);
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
        let mut open = Open::new(None, Text::new(""), Text::new(&text), Mode::Whole);
        open.edit(HEIGHTS, &[(0..0, "a\nb\n")], Selection::default());
        assert_eq!(open.rows().count_rows(), 12);
        assert!(open.wants_comparison());
    }
}
