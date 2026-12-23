//! The text of the open file, and where a place in it is after an edit.
//!
//! Every byte stays as it was read: line endings, also mixed ones, a mark at
//! the start and a missing last line feed. Only a line feed ends a line, as in
//! Git, so a text that ends in one has no empty line after it, though a cursor
//! can stand there.
//!
//! Places are counted in bytes everywhere. The rope below counts characters
//! and input methods count UTF-16 units; both are turned into bytes only here.

use std::{
    borrow::Cow,
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

use ropey::Rope;

/// The text of one file. A copy costs nothing and stays as it is, so work in
/// the background reads one while the person types on.
#[derive(Clone, Debug)]
pub struct Text {
    rope: Rope,
    version: u64,
}

/// Counted for all texts together, so no two of different files are equal.
static VERSIONS: AtomicU64 = AtomicU64::new(0);

fn next_version() -> u64 {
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

    /// A piece of the text, between two whole characters.
    pub fn slice(&self, bytes: Range<usize>) -> Cow<'_, str> {
        self.rope.byte_slice(bytes).into()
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
    pub fn edit(&mut self, edits: &[(Range<usize>, &str)]) -> Edited {
        let before = self.clone();
        // The last one first, so the ranges above it still hold.
        for (bytes, with) in edits.iter().rev() {
            let start = self.rope.byte_to_char(bytes.start);
            self.rope.remove(start..self.rope.byte_to_char(bytes.end));
            self.rope.insert(start, with);
        }
        self.version = next_version();
        let mut longer = 0_isize;
        let changes = edits.iter().map(|(bytes, with)| {
            let start = bytes.start.strict_add_signed(longer);
            longer += with.len() as isize - bytes.len() as isize;
            Change {
                before: bytes.clone(),
                after: start..start + with.len(),
            }
        });
        Edited {
            changes: changes.collect(),
            before,
            after: self.clone(),
        }
    }

    /// The start of the character a byte is in.
    fn whole(&self, byte: usize) -> usize {
        self.rope.char_to_byte(self.rope.byte_to_char(byte))
    }
}

/// Bytes of the text before, and those that took their place.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    before: Range<usize>,
    after: Range<usize>,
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

/// How much of a line an edit took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    /// Nothing of it.
    Nothing,
    /// Some of it, or something was put into it.
    Part,
    /// All of it, with its ending.
    All,
}

impl Edited {
    /// The text before.
    pub fn before(&self) -> &Text {
        &self.before
    }

    /// The text after.
    pub fn after(&self) -> &Text {
        &self.after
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

    /// Where a line of the text before is now.
    pub fn line(&self, line: usize) -> usize {
        let start = self.before.start_of(line);
        self.after.line_of(self.follow(start, Keeps::After))
    }

    /// How much was taken of a line of the text before.
    pub fn taken(&self, line: usize) -> Taken {
        let (start, end) = (self.before.start_of(line), self.before.start_of(line + 1));
        let first = self.changes.partition_point(|c| c.before.end <= start);
        match self.changes.get(first).map(|c| &c.before) {
            Some(taken) if taken.start <= start && taken.end >= end => Taken::All,
            Some(taken) if taken.start < end => Taken::Part,
            _ => Taken::Nothing,
        }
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
    /// The bytes selected.
    pub fn bytes(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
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
            let at = edited.follow(start, keeps);
            return Self {
                anchor: at,
                head: at,
            };
        }
        let start = edited.follow(start, Keeps::After);
        let end = edited.follow(end, Keeps::Before).max(start);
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
        // Not into the middle of a character.
        assert_eq!(moved("ab|c", "abc", "x界"), "x|界");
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
    fn a_line_knows_how_much_of_it_was_taken() {
        use Taken::{All, Nothing, Part};
        let taken = |edits: &[(Range<usize>, &str)]| {
            let edited = Text::new("aa\nbb\ncc\n").edit(edits);
            [0, 1, 2].map(|line| edited.taken(line))
        };
        assert_eq!(taken(&[(3..3, "x\n")]), [Nothing; 3]);
        assert_eq!(taken(&[(4..4, "\n")]), [Nothing, Part, Nothing]);
        assert_eq!(taken(&[(3..6, "")]), [Nothing, All, Nothing]);
        assert_eq!(taken(&[(1..6, "x"), (8..8, "y")]), [Part, All, Part]);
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
            }
        }
    }
}
