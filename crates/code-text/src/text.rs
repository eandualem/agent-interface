//! The text of the open file, and where a place in it is after an edit.
//!
//! Every byte stays as it was read: line endings, also mixed ones, a mark at
//! the start and a missing last line feed. Only a line feed ends a line, as in
//! Git, so a text that ends in one has no empty line after it, though a cursor
//! can stand there.
//!
//! Places are counted in bytes everywhere. The rope below counts characters
//! and input methods count UTF-16 units; both are turned into bytes only here.

mod across;

use std::{
    borrow::Cow,
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

use ropey::Rope;
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete, UnicodeSegmentation};
use unicode_width::UnicodeWidthChar;

/// The text of one file. A copy costs nothing and stays as it is, so work in
/// the background reads one while the person types on.
#[derive(Clone, Debug)]
pub struct Text {
    rope: Rope,
    version: u64,
}

/// What some files start with, to say how they are written.
const MARK: char = '\u{feff}';

/// The bytes after a place that tell where the character there ends. For one
/// that is longer, with all its marks, twice as many are looked at, and so on.
const AROUND: usize = 128;

/// Edits with no more than so many bytes between two, about a line or two, are
/// written into the text as one piece. Finding the place of each takes longer
/// than copying what stands between them.
const NEAR: usize = 256;

/// Counted for all texts together, so no two of different files are equal.
static VERSIONS: AtomicU64 = AtomicU64::new(0);

/// One that nothing else has.
pub(crate) fn next_version() -> u64 {
    VERSIONS.fetch_add(1, Ordering::Relaxed)
}

impl Text {
    /// Take a text as it was read.
    pub fn new(text: &str) -> Self {
        Self {
            rope: Rope::from_str(text),
            version: next_version(),
        }
    }

    /// Two texts of the same version are the same. An answer made for another
    /// version than the one shown is out of date.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The first byte a cursor can stand at. A mark that some files start with
    /// stays above it, whatever is typed or taken out there.
    pub fn first(&self) -> usize {
        match self.rope.get_char(0) {
            Some(MARK) => MARK.len_utf8(),
            _ => 0,
        }
    }

    /// The length in bytes, where a cursor stands at the end.
    pub fn end(&self) -> usize {
        self.rope.len_bytes()
    }

    /// How many lines there are.
    pub fn lines(&self) -> usize {
        self.rope.len_lines() - usize::from(self.start_of(self.rope.len_lines() - 1) == self.end())
    }

    /// The line a byte is in. The end of a text that ends in a line feed is
    /// in none: this gives [`Text::lines`] there.
    pub fn line_of(&self, byte: usize) -> usize {
        self.rope.byte_to_line(byte)
    }

    /// Where a line starts. The line after the last one starts at the end.
    pub fn start_of(&self, line: usize) -> usize {
        self.rope.line_to_byte(line.min(self.rope.len_lines()))
    }

    /// The bytes of a line without its ending.
    pub fn line(&self, line: usize) -> Range<usize> {
        let (start, mut end) = (self.start_of(line), self.start_of(line + 1));
        if end > start && self.rope.byte(end - 1) == b'\n' {
            end -= 1;
            if end > start && self.rope.byte(end - 1) == b'\r' {
                end -= 1;
            }
        }
        start..end
    }

    /// The spaces and tabs a line starts with.
    pub(crate) fn blanks(&self, line: usize) -> Range<usize> {
        let start = self.start_of(line).max(self.first());
        let bytes = self.rope.bytes_at(start);
        let blanks = bytes.take_while(|byte| matches!(byte, b' ' | b'\t'));
        start..start + blanks.count()
    }

    /// Whether a line has anything but such blanks.
    pub(crate) fn has_words(&self, line: usize) -> bool {
        self.blanks(line).end < self.line(line).end
    }

    /// Those of some lines that have words, each with the blanks it starts
    /// with. This goes from line to line, as finding each one in the text
    /// takes many times as long.
    pub(crate) fn with_words(
        &self,
        lines: Range<usize>,
    ) -> impl Iterator<Item = (usize, Range<usize>)> {
        let first = self.first();
        let mut next = self.start_of(lines.start);
        let all = self.rope.lines_at(lines.start);
        lines.zip(all).filter_map(move |(line, text)| {
            let (above, start) = (next, next.max(first));
            next += text.len_bytes();
            let mut rest = text.bytes_at(start - above).enumerate();
            let (blanks, byte) = rest.find(|(_, byte)| !matches!(byte, b' ' | b'\t'))?;
            let is_ending =
                byte == b'\n' || byte == b'\r' && matches!(rest.next(), Some((_, b'\n')));
            (!is_ending).then_some((line, start..start + blanks))
        })
    }

    /// A piece of the text, between two whole characters.
    pub fn slice(&self, bytes: Range<usize>) -> Cow<'_, str> {
        self.rope.byte_slice(bytes).into()
    }

    /// Whether both have the same bytes. This can take all of both texts.
    pub fn is_same(&self, other: &Self) -> bool {
        self.version == other.version || self.rope == other.rope
    }

    /// All of the text in pieces, to be written or looked through.
    pub fn chunks(&self) -> impl Iterator<Item = &str> {
        self.rope.chunks()
    }

    /// The UTF-16 units before a byte.
    pub fn utf16_of(&self, byte: usize) -> usize {
        self.rope.char_to_utf16_cu(self.rope.byte_to_char(byte))
    }

    /// The byte that many UTF-16 units into the text, at the start of a
    /// character. An input method can ask for more than there is.
    pub fn byte_of_utf16(&self, units: usize) -> usize {
        let units = units.min(self.rope.len_utf16_cu());
        self.rope.char_to_byte(self.rope.utf16_cu_to_char(units))
    }

    /// Put other text in the place of some, each range between two whole
    /// characters of the text as it is now, in order and apart.
    pub fn edit<S: AsRef<str>>(&mut self, edits: &[(Range<usize>, S)]) -> Edited {
        debug_assert!(
            edits.is_sorted_by(|above, below| above.0.end < below.0.start),
            "edits are given in order and apart"
        );
        let before = self.clone();
        let is_near = |above: &(Range<usize>, S), below: &(Range<usize>, S)| {
            below.0.start - above.0.end <= NEAR
        };
        // The last one first, so the ranges above it still hold.
        for near in edits.chunk_by(is_near).rev() {
            let (bytes, with) = match near {
                [] => continue,
                [(bytes, with)] => (bytes.clone(), Cow::Borrowed(with.as_ref())),
                [(first, _), .., (last, _)] => {
                    let bytes = first.start..last.end;
                    (bytes.clone(), Cow::Owned(before.with(bytes, near)))
                }
            };
            let start = self.rope.byte_to_char(bytes.start);
            self.rope.remove(start..self.rope.byte_to_char(bytes.end));
            self.rope.insert(start, &with);
        }
        self.version = next_version();
        let mut longer = 0_isize;
        let changes = edits.iter().map(|(bytes, with)| {
            let start = bytes.start.strict_add_signed(longer);
            let change = Change {
                before: bytes.clone(),
                after: start..start + with.as_ref().len(),
            };
            longer += change.longer();
            change
        });
        Edited {
            changes: changes.collect(),
            before,
            after: self.clone(),
        }
    }

    /// A piece of the text with some edits made in it, the first at its start
    /// and the last at its end.
    fn with<S: AsRef<str>>(&self, bytes: Range<usize>, edits: &[(Range<usize>, S)]) -> String {
        let start = bytes.start;
        let old = self.slice(bytes);
        let longer: usize = edits.iter().map(|(_, with)| with.as_ref().len()).sum();
        let mut new = String::with_capacity(old.len() + longer);
        let mut above = 0;
        for (bytes, with) in edits {
            new.push_str(&old[above..bytes.start - start]);
            new.push_str(with.as_ref());
            above = bytes.end - start;
        }
        new
    }

    /// The lines that hold some bytes, and the line they end in, of all
    /// `lines` there are.
    fn around(&self, bytes: &Range<usize>, lines: usize) -> Range<usize> {
        let first = self.line_of(bytes.start);
        let last = if bytes.is_empty() {
            first
        } else {
            self.line_of(bytes.end)
        };
        first..(last + 1).min(lines)
    }

    /// The nearest place at or before a byte where a cursor can stand: not
    /// inside a character of several parts, nor in a line ending.
    pub(crate) fn stop(&self, byte: usize) -> usize {
        let line = self.line(self.line_of(byte));
        if byte >= line.end {
            return line.end;
        }
        let byte = self.whole(byte);
        // What makes one character of several parts can stand far before them, as
        // in a row of flags, so the pieces before this one are looked at as well,
        // but only where it matters.
        let (mut piece, mut start, ..) = self.rope.chunk_at_byte(byte);
        let mut cursor = GraphemeCursor::new(byte, self.rope.len_bytes(), true);
        let look_before = |cursor: &mut GraphemeCursor, end: usize| {
            let (piece, start, ..) = self.rope.chunk_at_byte(end - 1);
            cursor.provide_context(piece, start);
        };
        let is_stop = loop {
            match cursor.is_boundary(piece, start) {
                Ok(is_stop) => break is_stop,
                Err(GraphemeIncomplete::PreContext(end)) => look_before(&mut cursor, end),
                Err(_) => break true,
            }
        };
        if is_stop {
            return byte.max(self.first());
        }
        let stop = loop {
            match cursor.prev_boundary(piece, start) {
                Ok(stop) => break stop.unwrap_or(line.start),
                Err(GraphemeIncomplete::PrevChunk) => {
                    (piece, start, ..) = self.rope.chunk_at_byte(start - 1);
                }
                Err(GraphemeIncomplete::PreContext(end)) => look_before(&mut cursor, end),
                Err(_) => break byte,
            }
        };
        stop.max(self.first())
    }

    /// Some bytes, with the whole of the characters that they only reach into.
    pub fn whole_characters(&self, bytes: Range<usize>) -> Range<usize> {
        let end = self.stop(bytes.end);
        let end = if end < bytes.end { self.past(end) } else { end };
        self.stop(bytes.start)..end
    }

    /// Where the character ends that starts at a byte. A line ending is none:
    /// this gives the same byte there.
    pub(crate) fn past(&self, byte: usize) -> usize {
        let end = self.line(self.line_of(byte)).end;
        // Not all of a long line.
        let mut around = AROUND;
        loop {
            let seen = self.whole((byte + around).min(end));
            let text = self.slice(byte..seen);
            let past = byte + text.graphemes(true).next().map_or(0, str::len);
            if past < seen || seen == end {
                return past;
            }
            around *= 2;
        }
    }

    /// The word at a place, or the one that ends there. Where there is none:
    /// the blanks, or else the one character that follows. A word is made as
    /// in code, so `_` belongs to it and `.` does not. An accent or another
    /// mark without a width goes with the character it stands on.
    pub fn word(&self, byte: usize) -> Range<usize> {
        let byte = self.stop(byte);
        let following = self.rope.chars_at(self.rope.byte_to_char(byte));
        let preceding = following.clone().reversed();
        let after = following.clone().next().and_then(sort);
        let before = preceding.clone().find_map(sort);
        let wanted = match (before, after) {
            (_, Some(Sort::Word)) | (Some(Sort::Word), _) => Sort::Word,
            (_, Some(Sort::Blank)) => Sort::Blank,
            _ => return byte..self.past(byte),
        };
        let same = |c: &char| sort(*c).is_none_or(|sort| sort == wanted);
        let after: usize = following.take_while(same).map(char::len_utf8).sum();
        // Going back, a mark comes before what it stands on, and only counts
        // once that belongs to the word.
        let (mut before, mut passed) = (0, 0);
        for c in preceding.take_while(same) {
            passed += c.len_utf8();
            if sort(c).is_some() {
                before = passed;
            }
        }
        byte - before..byte + after
    }

    /// The start of the character a byte is in.
    pub(crate) fn whole(&self, byte: usize) -> usize {
        self.rope.char_to_byte(self.rope.byte_to_char(byte))
    }
}

/// What sort of character it is, to tell words apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sort {
    Word,
    Blank,
    Other,
}

/// The sort of a character. `None` for a mark: that is as what it stands on.
pub(crate) fn sort(c: char) -> Option<Sort> {
    match c {
        '\r' | '\n' | MARK => Some(Sort::Other),
        c if c.is_alphanumeric() || c == '_' => Some(Sort::Word),
        c if c.width() == Some(0) => None,
        c if c.is_whitespace() => Some(Sort::Blank),
        _ => Some(Sort::Other),
    }
}

/// Bytes of the text before, and those that took their place.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    before: Range<usize>,
    after: Range<usize>,
}

impl Change {
    /// By how many bytes the text got longer.
    fn longer(&self) -> isize {
        self.after.len() as isize - self.before.len() as isize
    }
}

/// One text and the one made from it. The reader's place, the cursor and the
/// selection are all moved by this, so they cannot come apart.
#[derive(Clone, Debug)]
pub struct Edited {
    before: Text,
    after: Text,
    /// In order and apart.
    changes: Vec<Change>,
}

/// Where a place goes when text is put in right at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keeps {
    /// It stays with what is before it.
    Before,
    /// It stays with what follows it.
    After,
}

/// What an edit did to a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// It is as it was.
    Same,
    /// It reads differently, or another stands in its place.
    Changed,
    /// It was taken out and nothing was put in its place.
    Gone,
}

impl Edited {
    /// From a text to another, by the bytes that differ, in order and apart.
    pub(crate) fn new(
        before: &Text,
        after: &Text,
        changes: impl Iterator<Item = (Range<usize>, Range<usize>)>,
    ) -> Self {
        let changes = changes.map(|(before, after)| Change { before, after });
        Self {
            before: before.clone(),
            after: after.clone(),
            changes: changes.collect(),
        }
    }

    /// The way back, from the text after to the one before.
    pub fn inverse(&self) -> Self {
        let changes = self.changes.iter().map(|change| Change {
            before: change.after.clone(),
            after: change.before.clone(),
        });
        Self {
            before: self.after.clone(),
            after: self.before.clone(),
            changes: changes.collect(),
        }
    }

    /// This edit and the next one as if they were one. What the next one takes
    /// out again was never there, and what it puts back was never gone.
    pub fn then(&self, next: &Self) -> Self {
        debug_assert_eq!(self.after.version, next.before.version);
        let mut first = self.changes.iter().peekable();
        let mut second = next.changes.iter().peekable();
        let mut changes = Vec::new();
        // How much longer each of the two has made the text so far.
        let (mut longer, mut longer_next) = (0_isize, 0_isize);
        // All places are those in the text between the two.
        while let Some(start) = [
            first.peek().map(|change| change.after.start),
            second.peek().map(|change| change.before.start),
        ]
        .into_iter()
        .flatten()
        .min()
        {
            let before = start.strict_add_signed(-longer);
            let after = start.strict_add_signed(longer_next);
            let mut end = start;
            // What overlaps or touches is one change, so that they stay apart.
            loop {
                if let Some(change) = first.next_if(|change| change.after.start <= end) {
                    end = end.max(change.after.end);
                    longer += change.longer();
                } else if let Some(change) = second.next_if(|change| change.before.start <= end) {
                    end = end.max(change.before.end);
                    longer_next += change.longer();
                } else {
                    break;
                }
            }
            let change = Change {
                before: before..end.strict_add_signed(-longer),
                after: after..end.strict_add_signed(longer_next),
            };
            let is_same = change.before.len() == change.after.len()
                && self.before.slice(change.before.clone())
                    == next.after.slice(change.after.clone());
            if !is_same {
                changes.push(change);
            }
        }
        Self {
            before: self.before.clone(),
            after: next.after.clone(),
            changes,
        }
    }

    /// Whether both texts are the same.
    pub fn is_nothing(&self) -> bool {
        self.changes.is_empty()
    }

    /// The text before.
    pub fn before(&self) -> &Text {
        &self.before
    }

    /// The text after.
    pub fn after(&self) -> &Text {
        &self.after
    }

    /// The bytes taken out and those put in their place, if this is one edit alone.
    pub(crate) fn only(&self) -> Option<(Range<usize>, Range<usize>)> {
        match self.changes.as_slice() {
            [Change { before, after }] => Some((before.clone(), after.clone())),
            _ => None,
        }
    }

    /// Where a byte of the text before is now. In text that was replaced it
    /// stays as many lines down and as far into its line, as near as the new
    /// text allows: that is where the person was looking.
    pub fn follow(&self, byte: usize, keeps: Keeps) -> usize {
        let next = self.changes.partition_point(|c| c.before.end < byte);
        let change = self.changes.get(next);
        let Some(Change { before, after }) = change.filter(|c| c.before.start <= byte) else {
            let above = next.checked_sub(1).map(|above| &self.changes[above]);
            return above.map_or(byte, |c| c.after.end + byte - c.before.end);
        };
        if byte == before.end && (keeps == Keeps::After || !before.is_empty()) {
            return after.end;
        }
        if byte == before.start {
            return after.start;
        }
        let line = self.before.line_of(byte);
        let down = line - self.before.line_of(before.start);
        let into = byte - self.before.start_of(line);
        let line = self.after.line_of(after.start) + down;
        if line > self.after.line_of(after.end) {
            return after.end;
        }
        let line = self.after.line(line);
        let byte = self.after.whole((line.start + into).min(line.end));
        byte.clamp(after.start, after.end)
    }

    /// Where a byte is now that nothing was put in for. Text put in right at
    /// it goes behind it.
    pub(crate) fn kept(&self, byte: usize) -> Option<usize> {
        let next = self.changes.partition_point(|c| c.before.start < byte);
        match next.checked_sub(1).map(|above| &self.changes[above]) {
            None => Some(byte),
            Some(above) => Some(above.after.end + byte.checked_sub(above.before.end)?),
        }
    }

    /// Where a line of the text before is now.
    pub fn line(&self, line: usize) -> usize {
        let start = self.before.start_of(line);
        self.after.line_of(self.follow(start, Keeps::After))
    }

    /// What became of a line of the text before.
    pub fn fate(&self, line: usize) -> Fate {
        let (start, end) = (self.before.start_of(line), self.before.start_of(line + 1));
        let first = self.changes.partition_point(|c| c.before.end <= start);
        match self.changes.get(first) {
            Some(Change { before, .. }) if before.start >= end => Fate::Same,
            Some(Change { before, after })
                if before.start <= start && before.end >= end && after.is_empty() =>
            {
                Fate::Gone
            }
            Some(_) => Fate::Changed,
            None => Fate::Same,
        }
    }

    /// The lines that were edited, in both texts. All others are the same,
    /// and at least a line feed is, between two of these.
    pub fn lines(&self) -> Vec<(Range<usize>, Range<usize>)> {
        let mut lines: Vec<(Range<usize>, Range<usize>)> = Vec::new();
        // Asked once, as there can be a change in each of many lines.
        let (all_old, all_new) = (self.before.lines(), self.after.lines());
        for Change { before, after } in &self.changes {
            let old = self.before.around(before, all_old);
            let new = self.after.around(after, all_new);
            match lines.last_mut() {
                Some(last) if last.0.end > old.start => {
                    last.0.end = old.end;
                    last.1.end = new.end;
                }
                _ => lines.push((old, new)),
            }
        }
        lines
    }
}

/// What is selected, in bytes. Without anything selected, the cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// Where it was begun.
    pub anchor: usize,
    /// Where it was drawn to, and where the cursor is.
    pub head: usize,
}

impl Selection {
    /// Nothing selected, and the cursor at a byte.
    pub fn at(byte: usize) -> Self {
        Self {
            anchor: byte,
            head: byte,
        }
    }

    /// The same, but nowhere before the first place a cursor can stand at, nor
    /// inside a line ending, as when what stood between its two bytes is gone.
    pub(crate) fn within(self, text: &Text) -> Self {
        let within = |byte: usize| {
            let byte = byte.max(text.first());
            byte.min(text.line(text.line_of(byte)).end)
        };
        Self {
            anchor: within(self.anchor),
            head: within(self.head),
        }
    }

    /// The bytes selected.
    pub fn bytes(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    /// The lines it is in. One it only reaches the start of is none of them.
    pub(crate) fn lines(self, text: &Text) -> Range<usize> {
        let Range { start, end } = self.bytes();
        let (first, last) = (text.line_of(start), text.line_of(end));
        let reaches = last > first && end == text.start_of(last);
        first..last + usize::from(!reaches)
    }

    /// The same selection after an edit that was not made at it. What is put
    /// in at one of its ends does not become part of it.
    pub fn follow(self, edited: &Edited) -> Self {
        let Range { start, end } = self.bytes();
        if start == end {
            // At the end of the text there is nothing to stay with below, so
            // lines an agent adds there do not carry the cursor off.
            let at_end = start == edited.before.end();
            let keeps = if at_end { Keeps::Before } else { Keeps::After };
            return Self::at(edited.after.stop(edited.follow(start, keeps)));
        }
        let start = edited.after.stop(edited.follow(start, Keeps::After));
        let end = edited.after.stop(edited.follow(end, Keeps::Before));
        let end = end.max(start);
        if self.anchor <= self.head {
            Self {
                anchor: start,
                head: end,
            }
        } else {
            Self {
                anchor: end,
                head: start,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &Text) -> String {
        text.chunks().collect()
    }

    /// A mark at the start, every kind of line ending, characters of one to
    /// four bytes, some of several parts, and no last line feed.
    const MIXED: &str = "\u{feff}quay\r\n\r\ne\u{301}t\u{e9}\n👩\u{200d}💻 ferry\r\n\ta\rb\r\r\n界";

    #[test]
    fn every_byte_stays_but_those_of_the_edit() {
        let mut text = Text::new(MIXED);
        assert_eq!(all(&text), MIXED);
        let at = MIXED.find("ferry").unwrap();
        let edited = text.edit(&[(at..at + 5, "boat\r\n"), (MIXED.len()..MIXED.len(), "!")]);
        assert_eq!(all(&text), MIXED.replace("ferry", "boat\r\n") + "!");
        assert_eq!(all(edited.before()), MIXED);
        assert_ne!(edited.before().version(), text.version());
        assert_eq!(edited.after().version(), text.version());
        text.edit(&[(at..at + 6, "ferry"), (text.end() - 1..text.end(), "")]);
        assert_eq!(all(&text), MIXED);
    }

    #[test]
    fn a_word_is_what_code_calls_one() {
        let line = "  quay.cross_to(cafe\u{301}); 👩\u{200d}💻\r\n";
        let text = Text::new(line);
        let word = |place: &str| {
            let at = line.find(place).unwrap() + place.len();
            line[text.word(at)].to_owned()
        };
        assert_eq!(word("qu"), "quay");
        assert_eq!(word("quay"), "quay", "right after it");
        assert_eq!(word("quay."), "cross_to");
        assert_eq!(word("caf"), "cafe\u{301}");
        assert_eq!(word("e\u{301})"), ";");
        assert_eq!(word("; "), "👩\u{200d}💻");
        assert_eq!(&line[text.word(0)], "  ");
        assert_eq!(text.word(line.len() - 2).len(), 0, "the end of the line");
        assert_eq!(text.word(line.len()).len(), 0, "the end of the text");
        assert_eq!(Text::new("").word(0), 0..0);
    }

    /// Two letters make a flag, so where one starts depends on all before it.
    #[test]
    fn a_long_row_of_flags_is_cut_only_between_two() {
        let flag = "\u{1f1eb}\u{1f1f7}";
        for flags in [1, 17, 40, 300] {
            let text = Text::new(&format!("a{}", flag.repeat(flags)));
            for byte in 1..text.end() {
                let start = 1 + (byte - 1) / flag.len() * flag.len();
                assert_eq!(text.stop(byte), start, "{flags} flags, from {byte}");
            }
        }
    }

    #[test]
    fn a_part_of_a_character_stands_for_all_of_it() {
        let text = Text::new("cafe\u{301} \u{1f469}\u{200d}\u{1f4bb}.");
        for (part, whole) in [(0..3, 0..3), (3..4, 3..6), (2..5, 2..6), (4..6, 3..6)] {
            assert_eq!(text.whole_characters(part), whole);
        }
        // Each of two people or things that are drawn as one.
        for part in [7..11, 14..18] {
            assert_eq!(text.whole_characters(part), 7..18);
        }
    }

    #[test]
    fn a_letter_with_any_number_of_marks_is_one_character() {
        for marks in [1, 62, 63, 64, 80, 400] {
            let line = format!("ba{}c", "\u{301}".repeat(marks));
            let (text, end) = (Text::new(&line), line.len() - 1);
            assert_eq!(text.past(1), end, "{marks} marks");
            for byte in [1, 2, end / 2, end - 1] {
                assert_eq!(text.stop(byte), 1, "{marks} marks, from {byte}");
            }
            assert_eq!(text.stop(end), end, "{marks} marks");
        }
    }

    #[test]
    fn a_mark_is_never_a_word_without_what_it_stands_on() {
        for (line, at, expected) in [
            ("a ⚠\u{fe0f} b", "a ⚠\u{fe0f}", " "),
            ("a ∉\u{20d2};", "a ∉\u{20d2}", ";"),
            ("a ⚠\u{fe0f}", "a ", "⚠\u{fe0f}"),
            ("⚠\u{fe0f}word", "⚠\u{fe0f}", "word"),
            ("⚠\u{fe0f}word", "⚠\u{fe0f}wo", "word"),
            (
                "e\u{301}te\u{301} ",
                "e\u{301}te\u{301}",
                "e\u{301}te\u{301}",
            ),
        ] {
            let found = Text::new(line).word(at.len());
            assert_eq!(&line[found], expected, "{line} after {at}");
        }
    }

    #[test]
    fn utf16_and_bytes_agree_at_every_character() {
        let text = Text::new(MIXED);
        for (byte, _) in MIXED.char_indices().chain([(MIXED.len(), ' ')]) {
            let units = MIXED[..byte].encode_utf16().count();
            assert_eq!(text.utf16_of(byte), units, "at {byte}");
            assert_eq!(text.byte_of_utf16(units), byte, "at {byte}");
        }
        // Inside a pair, and past the end.
        let laptop = MIXED.find('💻').unwrap();
        assert_eq!(text.byte_of_utf16(text.utf16_of(laptop) + 1), laptop);
        assert_eq!(text.byte_of_utf16(1000), MIXED.len());
    }

    #[test]
    fn only_a_line_feed_ends_a_line() {
        let lines = |text: &str| -> Vec<String> {
            let text = Text::new(text);
            (0..text.lines())
                .map(|line| text.slice(text.line(line)).into_owned())
                .collect()
        };
        assert_eq!(lines(""), [""; 0]);
        assert_eq!(lines("a"), ["a"]);
        assert_eq!(lines("a\n"), ["a"]);
        assert_eq!(lines("\n\n"), ["", ""]);
        assert_eq!(lines("a\r\nb\rc\u{2028}d\r"), ["a", "b\rc\u{2028}d\r"]);

        let text = Text::new("a\nb\n");
        assert_eq!((text.line_of(4), text.start_of(2)), (2, 4));
        assert_eq!(text.line(2), 4..4);
    }

    /// Edit `text`, with the cursor or a selection drawn into it as `|`.
    fn moved(text: &str, find: &str, with: &str) -> String {
        let marks: Vec<usize> = text.match_indices('|').map(|(at, _)| at).collect();
        let selection = Selection {
            anchor: *marks.last().unwrap() - (marks.len() - 1),
            head: marks[0],
        };
        let mut plain = Text::new(&text.replace('|', ""));
        let at = all(&plain).find(find).unwrap();
        let edited = plain.edit(&[(at..at + find.len(), with)]);
        let now = selection.follow(&edited);
        assert!(now.anchor >= now.head, "the ends changed places");
        let mut drawn = all(&plain);
        drawn.insert(now.anchor, '|');
        if marks.len() > 1 {
            drawn.insert(now.head, '|');
        }
        drawn
    }

    #[test]
    fn a_cursor_stays_with_the_text_around_it() {
        assert_eq!(moved("a\nb|c\n", "a", "x\ny\nz"), "x\ny\nz\nb|c\n");
        assert_eq!(moved("a|a\nb\n", "b", "x"), "a|a\nx\n");
        // Its line was taken out, and the last ones too.
        assert_eq!(moved("a\nb|c\nd\n", "bc\n", ""), "a\n|d\n");
        assert_eq!(moved("a\nb|c\n", "\nbc\n", ""), "a|");
    }

    #[test]
    fn a_cursor_in_replaced_lines_stays_as_far_down_and_in() {
        let new = "one\ntwo two\nthree\n";
        assert_eq!(
            moved("aa\nbbbbb|b\ncc\nd", "aa\nbbbbbb\ncc\n", new),
            "one\ntwo t|wo\nthree\nd"
        );
        assert_eq!(moved("aa\nbbbb|b\nc", "aa\nbbbbb\n", "x\ny\n"), "x\ny|\nc");
        assert_eq!(moved("aa\nbbbb|b\nc", "aa\nbbbbb\n", "x\n"), "x\n|c");
        // Not into the middle of a character, or of a line ending.
        assert_eq!(moved("ab|c", "abc", "x界"), "x|界");
        assert_eq!(
            moved("abcd|e\n", "abcde", "👩\u{200d}💻!"),
            "|👩\u{200d}💻!\n"
        );
        assert_eq!(moved("a\nb|\nc", "\nc", "\r\nc"), "a\nb|\r\nc");
        let mut text = Text::new("a\nb\n");
        let edited = text.edit(&[(1..1, "\r"), (3..3, "\r")]);
        let at = |byte| Selection {
            anchor: byte,
            head: byte,
        };
        assert_eq!(at(1).follow(&edited), at(1));
        assert_eq!(at(3).follow(&edited), at(4));
    }

    #[test]
    fn what_is_put_in_at_the_ends_is_not_selected() {
        let put_in = |at: usize, text: &str| {
            let mut text = Text::new(text);
            let edited = text.edit(&[(at..at, "x\n")]);
            move |anchor, head| Selection { anchor, head }.follow(&edited)
        };
        let is = |anchor, head| Selection { anchor, head };
        assert_eq!(put_in(2, "a\nb\nc\n")(2, 4), is(4, 6));
        assert_eq!(put_in(4, "a\nb\nc\n")(4, 2), is(4, 2));
        assert_eq!(put_in(2, "a\nb\nc\n")(2, 2), is(4, 4));
        // At the end of the text the cursor stays where it is.
        assert_eq!(put_in(4, "a\nb\n")(4, 4), is(4, 4));
        assert_eq!(moved("a|b\nc|d", "b\nc", ""), "a||d");
    }

    #[test]
    fn what_was_put_in_and_taken_out_again_is_no_change() {
        let mut text = Text::new("a\nb\n");
        let typed = text.edit(&[(1..1, "xy")]);
        assert!(!typed.then(&text.edit(&[(2..3, "")])).is_nothing());
        text = typed.after().clone();
        assert!(typed.then(&text.edit(&[(1..3, "")])).is_nothing());
        // And what was taken out and put in again.
        let mut text = Text::new("a\nferry\n");
        let gone = text.edit(&[(0..0, "x"), (2..7, "quay\nb")]);
        let back = text.edit(&[(3..9, "ferry")]);
        assert_eq!(gone.then(&back).lines(), [(0..1, 0..1)]);
    }

    #[test]
    fn a_line_knows_what_became_of_it() {
        use Fate::{Changed, Gone, Same};
        let fates = |edits: &[(Range<usize>, &str)]| {
            let edited = Text::new("aa\nbb\ncc\n").edit(edits);
            [0, 1, 2].map(|line| edited.fate(line))
        };
        assert_eq!(fates(&[(3..3, "x\n")]), [Same; 3]);
        assert_eq!(fates(&[(4..4, "\n")]), [Same, Changed, Same]);
        assert_eq!(fates(&[(3..6, "")]), [Same, Gone, Same]);
        assert_eq!(fates(&[(3..6, "x\n")]), [Same, Changed, Same]);
        assert_eq!(fates(&[(1..6, ""), (8..8, "y")]), [Changed, Gone, Changed]);
    }

    #[test]
    fn the_edited_lines_are_told_for_both_texts() {
        let lines =
            |text: &str, edits: &[(Range<usize>, &str)]| Text::new(text).edit(edits).lines();
        assert_eq!(lines("a\nb\nc\n", &[(3..3, "\nx")]), [(1..2, 1..3)]);
        assert_eq!(lines("a\nb\nc\n", &[(1..2, "")]), [(0..2, 0..1)]);
        // After the last line feed, and before a missing one.
        assert_eq!(lines("a\n", &[(2..2, "b")]), [(1..1, 1..2)]);
        assert_eq!(lines("a\nb", &[(2..3, "")]), [(1..2, 1..1)]);
        assert_eq!(lines("", &[(0..0, "a\nb")]), [(0..0, 0..2)]);
        // Two in one line are one, two beside each other are not.
        assert_eq!(
            lines("abc\nd\ne\n", &[(0..1, "x\n"), (2..3, "y"), (4..5, "z")]),
            [(0..1, 0..2), (1..2, 2..3)]
        );
    }

    pub(super) struct Dice(pub(super) u64);

    impl Dice {
        pub(super) fn below(&mut self, end: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % end as u64) as usize
        }
    }

    /// The text after an edit, made from the one before by the ranges alone.
    pub(super) fn replayed(edited: &Edited) -> String {
        let apart = |above: &Change, below: &Change| {
            above.before.end < below.before.start && above.after.end < below.after.start
        };
        assert!(edited.changes.is_sorted_by(apart));
        let (mut text, after) = (all(&edited.before), all(&edited.after));
        for change in edited.changes.iter().rev() {
            text.replace_range(change.before.clone(), &after[change.after.clone()]);
        }
        text
    }

    #[test]
    fn lines_with_words_are_the_same_from_line_to_line_as_one_by_one() {
        for text in [
            MIXED,
            "",
            "\u{feff}",
            "\u{feff}  a\n \t\r\n\t\n\r\n \ra\n \r",
        ] {
            let text = Text::new(text);
            for first in 0..=text.lines() {
                let found: Vec<_> = text.with_words(first..text.lines()).collect();
                let lines = (first..text.lines()).filter(|line| text.has_words(*line));
                let wanted: Vec<_> = lines.map(|line| (line, text.blanks(line))).collect();
                assert_eq!(found, wanted);
            }
        }
    }

    #[test]
    fn edits_near_each_other_and_far_apart_give_the_text_together() {
        let mut dice = Dice(10);
        let plain = MIXED.repeat(100);
        let mut starts: Vec<usize> = plain.char_indices().map(|(at, _)| at).collect();
        starts.push(plain.len());
        for _ in 0..50 {
            // From the first byte to the last one.
            let (mut edits, mut next) = (Vec::new(), 0);
            while next < starts.len() {
                let last = (next + dice.below(4)).min(starts.len() - 1);
                let with = ["", "a", "\r\n", "界\n"][dice.below(4)];
                edits.push((starts[next]..starts[last], with));
                let apart = [20, 20, 20, 2 * NEAR][dice.below(4)];
                next = last + 1 + dice.below(apart);
                if last < starts.len() - 1 {
                    next = next.min(starts.len() - 1);
                }
            }
            let mut wanted = plain.clone();
            for (bytes, with) in edits.iter().rev() {
                wanted.replace_range(bytes.clone(), with);
            }
            let mut text = Text::new(&plain);
            let edited = text.edit(&edits);
            assert_eq!(all(&text), wanted);
            assert_eq!(text.lines(), wanted.split_inclusive('\n').count());
            // Each one is still a change of its own.
            assert_eq!(edited.changes.len(), edits.len());
            assert_eq!(replayed(&edited), wanted);
        }
    }

    #[test]
    fn many_edits_at_once_give_the_text_and_keep_every_place_in_it() {
        let pieces = [
            "a",
            "\n",
            "\r\n",
            "é",
            "界",
            "👩\u{200d}💻",
            "ferry",
            "",
            "\n\n",
        ];
        let mut dice = Dice(9);
        let mut plain = MIXED.to_owned();
        let mut text = Text::new(&plain);
        let mut all_so_far: Option<Edited> = None;
        for _ in 0..2000 {
            let starts: Vec<usize> = plain.char_indices().map(|(at, _)| at).collect();
            let mut edits: Vec<(Range<usize>, &str)> = Vec::new();
            let mut next = 0;
            while next < starts.len() && edits.len() < 3 {
                let first = next + dice.below(starts.len() - next);
                let last = (first + dice.below(6)).min(starts.len() - 1);
                let with = pieces[dice.below(pieces.len())];
                edits.push((starts[first]..starts[last], with));
                next = last + 1;
            }
            let mut wanted = plain.clone();
            for (bytes, with) in edits.iter().rev() {
                wanted.replace_range(bytes.clone(), with);
            }
            let edited = text.edit(&edits);
            assert_eq!(all(&text), wanted);
            assert_eq!(text.lines(), wanted.split_inclusive('\n').count());
            assert_eq!(replayed(&edited.inverse()), plain);
            let together = match &all_so_far {
                Some(earlier) => earlier.then(&edited),
                None => edited.clone(),
            };
            assert_eq!(replayed(&together), wanted);
            all_so_far = Some(together);

            let mut last = 0;
            for (byte, letter) in plain.char_indices() {
                let now = edited.follow(byte, Keeps::After);
                assert!(now >= last, "places change their order");
                assert!(wanted.is_char_boundary(now));
                last = now;
                if !edits.iter().any(|(bytes, _)| bytes.contains(&byte)) {
                    assert!(wanted[now..].starts_with(letter), "at {byte}");
                }
            }
            plain = wanted;
            if !(20..400).contains(&plain.len()) {
                plain = MIXED.to_owned();
                text = Text::new(&plain);
                all_so_far = None;
            }
        }
    }
}
