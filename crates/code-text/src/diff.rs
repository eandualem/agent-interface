//! Which lines differ from the base text, and which words in them.
//!
//! A whole file is compared in the background. After an edit only the lines
//! around it are, up to the unchanged ones on both sides, so what a person
//! types shows at once in a file of any length.

use std::{borrow::Cow, ops::Range};

use imara_diff::{Algorithm, Diff, InternedInput};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    rows::{Hunk, Rows},
    text::{Edited, Text},
};

/// The most that is compared before a letter is drawn, in lines and in bytes
/// of both texts together.
const AT_ONCE: (usize, usize) = (1_000, 64 << 10);

/// The most bytes of one change, of both texts together, that are looked
/// through for changed words.
const WORDS: usize = 64 << 10;

/// Compare two whole texts. This can take seconds and cannot be stopped, so
/// it belongs in the background, once at a time.
pub fn compare(base: &Text, current: &Text) -> Vec<Hunk> {
    lines(&whole(base), &whole(current))
}

/// What leads from one text to another that was read on its own. One with the
/// same bytes is no other text, and keeps its version. In the background too.
pub fn between(before: &Text, after: &Text) -> Edited {
    let (old, new) = (whole(before), whole(after));
    let hunks = lines(&old, &new);
    let after = if hunks.is_empty() { before } else { after };
    let changes = hunks.into_iter().map(|hunk| {
        let old_bytes = before.start_of(hunk.base.start)..before.start_of(hunk.base.end);
        let new_bytes = after.start_of(hunk.current.start)..after.start_of(hunk.current.end);
        let (old, new) = (&old[old_bytes.clone()], &new[new_bytes.clone()]);
        let (start, end) = same_ends(old, new);
        (
            old_bytes.start + start..old_bytes.end - end,
            new_bytes.start + start..new_bytes.end - end,
        )
    });
    Edited::new(before, after, changes)
}

/// Bring the changes up to date after an edit of the text that `rows` stand
/// for. Returns `false` if some lines were too many to be compared here. They
/// then stand as one change, which is true but can be more than is needed,
/// until the whole text has been compared again.
#[must_use]
pub fn follow(rows: &mut Rows, base: &Text, edited: &Edited) -> bool {
    let edits = edited.lines();
    let (Some((top, _)), Some((bottom, _))) = (edits.first(), edits.last()) else {
        return true;
    };
    // Those the edits can touch, and the one above, which says what line of
    // the base text is beside them. They go back into the rows together, as
    // all rows below are counted again for that.
    let all = rows.changes();
    let first = all.partition_point(|c| c.current.end < top.start);
    let first = first.saturating_sub(1);
    let near = first..all.partition_point(|c| c.current.start <= bottom.end);
    let mut changes = all[near.clone()].to_vec();
    let mut all_longer = 0;
    // First everything around each edit becomes one change. Edits further
    // down can still belong to the same one, so the texts are compared after.
    for (old, new) in &edits {
        // The edits above this one are in the changes already.
        let old = new.start..new.start + old.len();
        let longer = new.len() as isize - old.len() as isize;
        let (first, last, mut change) = around(&changes, old);
        change.current.end = change.current.end.strict_add_signed(longer);
        if longer != 0 {
            for below in &mut changes[last..] {
                below.current.start = below.current.start.strict_add_signed(longer);
                below.current.end = below.current.end.strict_add_signed(longer);
            }
        }
        let empty = change.base.is_empty() && change.current.is_empty();
        changes.splice(first..last, (!empty).then_some(change));
        all_longer += longer;
    }
    let mut complete = true;
    let mut below = changes.len();
    for (_, new) in edits.iter().rev() {
        let at = changes[..below].partition_point(|c| c.current.end < new.start);
        let Some(change) = changes[..below].get(at) else {
            continue;
        };
        if change.current.start > new.start {
            continue;
        }
        below = at;
        if change.base.is_empty() || change.current.is_empty() {
            continue;
        }
        let bytes = |text: &Text, lines: &Range<usize>| {
            text.start_of(lines.start)..text.start_of(lines.end)
        };
        let old = bytes(base, &change.base);
        let new = bytes(edited.after(), &change.current);
        if change.base.len() + change.current.len() > AT_ONCE.0 || old.len() + new.len() > AT_ONCE.1
        {
            complete = false;
            continue;
        }
        let mut found = lines(&base.slice(old), &edited.after().slice(new));
        for hunk in &mut found {
            for (lines, start) in [
                (&mut hunk.base, change.base.start),
                (&mut hunk.current, change.current.start),
            ] {
                *lines = lines.start + start..lines.end + start;
            }
        }
        changes.splice(at..=at, found);
    }
    rows.replace(near, changes, all_longer);
    complete
}

/// The changes that hold or touch some lines of the current text, and one
/// change that covers all of these.
fn around(changes: &[Hunk], lines: Range<usize>) -> (usize, usize, Hunk) {
    let first = changes.partition_point(|c| c.current.end < lines.start);
    let last = changes.partition_point(|c| c.current.start <= lines.end);
    // The line of the base text beside an unchanged one above change `next`.
    let in_base = |next: usize, line: usize| match next.checked_sub(1) {
        None => line,
        Some(above) => changes[above].base.end + line - changes[above].current.end,
    };
    let touched = &changes[first..last];
    let (base_start, start) = match touched.first() {
        Some(above) if above.current.start <= lines.start => {
            (above.base.start, above.current.start)
        }
        _ => (in_base(first, lines.start), lines.start),
    };
    let (base_end, end) = match touched.last() {
        Some(below) if below.current.end >= lines.end => (below.base.end, below.current.end),
        _ => (in_base(last, lines.end), lines.end),
    };
    let change = Hunk {
        base: base_start..base_end,
        current: start..end,
    };
    (first, last, change)
}

fn whole(text: &Text) -> Cow<'_, str> {
    text.slice(0..text.end())
}

fn lines(base: &str, current: &str) -> Vec<Hunk> {
    let input = InternedInput::new(base, current);
    // The histogram takes seconds where Myers takes milliseconds.
    let mut diff = Diff::compute(Algorithm::Myers, &input);
    diff.postprocess_lines(&input);
    let wide = |lines: Range<u32>| lines.start as usize..lines.end as usize;
    let hunks = diff.hunks().map(|hunk| Hunk {
        base: wide(hunk.before),
        current: wide(hunk.after),
    });
    hunks.collect()
}

/// How many bytes two texts share at the start, and then at the end, in whole
/// characters as a cursor sees them.
fn same_ends(old: &str, new: &str) -> (usize, usize) {
    let same = |pair: &(&str, &str)| pair.0 == pair.1;
    let length = |pair: (&str, &str)| pair.0.len();
    let pairs = old.graphemes(true).zip(new.graphemes(true));
    let start: usize = pairs.take_while(same).map(length).sum();
    let (old, new) = (&old[start..], &new[start..]);
    let pairs = old.graphemes(true).rev().zip(new.graphemes(true).rev());
    (start, pairs.take_while(same).map(length).sum())
}

/// The words that differ in one change, as bytes of the lines taken out and
/// of those put in. No range goes over the end of a line or holds the blanks at
/// its start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Words {
    /// In the lines taken out.
    pub removed: Vec<Range<usize>>,
    /// In the lines put in.
    pub added: Vec<Range<usize>>,
}

/// Compare the lines of one change word by word. A line that has little in
/// common with the other text has no such words: all of it is new.
pub fn words(base: &Text, current: &Text, change: &Hunk) -> Words {
    let bytes =
        |text: &Text, lines: &Range<usize>| text.start_of(lines.start)..text.start_of(lines.end);
    let (old, new) = (bytes(base, &change.base), bytes(current, &change.current));
    // Asked before any of it is copied out of the ropes.
    if old.is_empty() || new.is_empty() || old.len() + new.len() > WORDS {
        return Words::default();
    }
    words_of(&base.slice(old), &current.slice(new))
}

fn words_of(removed: &str, added: &str) -> Words {
    let (old, new) = (parts(removed), parts(added));
    let mut input = InternedInput::default();
    input.update_before(old.iter().copied());
    input.update_after(new.iter().copied());
    let mut diff = Diff::compute(Algorithm::Myers, &input);
    diff.postprocess_no_heuristic(&input);
    let mut stretches: Vec<imara_diff::Hunk> = Vec::new();
    for hunk in diff.hunks() {
        // A bracket or a blank between two changed words is not worth a hole.
        if let Some(last) = stretches.last_mut()
            && old[last.before.end as usize..hunk.before.start as usize]
                .iter()
                .all(|part| !part.contains('\n') && !part.starts_with(in_word))
        {
            // Where only one of them has words of a text, the bracket is not
            // between two words there, and is not marked.
            let sides = [
                (&mut last.before, hunk.before),
                (&mut last.after, hunk.after),
            ];
            for (joined, next) in sides {
                if Range::is_empty(joined) {
                    *joined = next;
                } else if !next.is_empty() {
                    joined.end = next.end;
                }
            }
        } else {
            stretches.push(hunk);
        }
    }
    Words {
        removed: marks(removed, &old, stretches.iter().map(|hunk| &hunk.before)),
        added: marks(added, &new, stretches.iter().map(|hunk| &hunk.after)),
    }
}

fn in_word(letter: char) -> bool {
    letter.is_alphanumeric() || letter == '_'
}

/// A text as words, runs of blanks, and single characters of any other kind.
fn parts(text: &str) -> Vec<&str> {
    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        Word,
        Blank,
        Other,
    }
    let mut parts = Vec::new();
    let (mut start, mut last) = (0, Kind::Other);
    for (at, cluster) in text.grapheme_indices(true) {
        let kind = if cluster.starts_with(in_word) {
            Kind::Word
        } else if cluster.starts_with(char::is_whitespace) && !cluster.contains('\n') {
            Kind::Blank
        } else {
            Kind::Other
        };
        if at > start && (kind == Kind::Other || kind != last) {
            parts.push(&text[start..at]);
            start = at;
        }
        last = kind;
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    parts
}

/// The bytes of some stretches of `parts`, line by line.
fn marks<'a>(
    text: &str,
    parts: &[&str],
    stretches: impl Iterator<Item = &'a Range<u32>>,
) -> Vec<Range<usize>> {
    let mut starts = vec![0];
    for part in parts {
        starts.push(starts[starts.len() - 1] + part.len());
    }
    let mut stretches = stretches
        .map(|parts| starts[parts.start as usize]..starts[parts.end as usize])
        .peekable();
    let ink = |text: &str| text.chars().filter(|c| !c.is_whitespace()).count();
    let mut marks: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let first = marks.len();
        // Marked, the blanks before the words would be a bar of nothing.
        let words = start + line.len() - line.trim_start().len();
        let end = start + line.trim_end_matches(['\r', '\n']).len();
        let next = start + line.len();
        while let Some(stretch) = stretches.peek() {
            let mark = stretch.start.max(words)..stretch.end.min(end);
            if mark.start < mark.end {
                marks.push(mark);
            }
            if stretch.end > next {
                break;
            }
            stretches.next();
        }
        let changed: usize = marks[first..].iter().map(|m| ink(&text[m.clone()])).sum();
        if (ink(line) - changed) * 3 < ink(line) {
            marks.truncate(first);
        }
        start = next;
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rows::Mode, text::Selection};

    struct Dice(u64);

    impl Dice {
        fn below(&mut self, end: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % end as u64) as usize
        }
    }

    /// What `rows.replace` asks for, and that the lines between the changes
    /// are the same in both texts.
    fn check(rows: &Rows, base: &Text, current: &Text) {
        let line = |text: &Text, line| {
            text.slice(text.start_of(line)..text.start_of(line + 1))
                .into_owned()
        };
        let end = Hunk {
            base: base.lines()..base.lines(),
            current: current.lines()..current.lines(),
        };
        let (mut old, mut new) = (0, 0);
        for (at, change) in rows.changes().iter().chain([&end]).enumerate() {
            let last = at == rows.changes().len();
            let gap = change.base.start - old;
            assert_eq!(change.current.start - new, gap);
            assert!(gap > 0 || at == 0 || last, "two changes touch");
            assert!(last || !change.base.is_empty() || !change.current.is_empty());
            for by in 0..gap {
                assert_eq!(line(base, old + by), line(current, new + by));
            }
            (old, new) = (change.base.end, change.current.end);
        }
    }

    /// Edit a text at random, some changes taken back whole, and look at the
    /// changes after each. `line` gives the text of a new line.
    fn edit_at_random(
        rounds: usize,
        base: &str,
        mut line: impl FnMut(&mut Dice) -> String,
        mut look: impl FnMut(&Rows, &Text, &Text),
    ) {
        let mut dice = Dice(21);
        let base = Text::new(base);
        let mut text = base.clone();
        let mut rows = Rows::new(Mode::Changed, Vec::new(), base.lines());
        for _ in 0..rounds {
            let mut edits: Vec<(Range<usize>, String)> = Vec::new();
            if !rows.changes().is_empty() && dice.below(3) == 0 {
                let change = &rows.changes()[dice.below(rows.changes().len())];
                let old = base.start_of(change.base.start)..base.start_of(change.base.end);
                let new = text.start_of(change.current.start)..text.start_of(change.current.end);
                edits.push((new, base.slice(old).into_owned()));
            } else {
                let mut next = 0;
                for _ in 0..=dice.below(3) {
                    let first = next + dice.below(12);
                    let last = first + dice.below(4);
                    if last > text.lines() {
                        break;
                    }
                    let (mut start, mut end) = (text.start_of(first), text.start_of(last));
                    // Often inside the lines, not at their starts.
                    if first < last && dice.below(2) == 0 {
                        let into = (start + dice.below(4)).min(text.line(first).end);
                        start = text.byte_of_utf16(text.utf16_of(into));
                        end = text.line(last - 1).end;
                    }
                    let with: String = (0..dice.below(3)).map(|_| line(&mut dice)).collect();
                    edits.push((start..end, with));
                    next = last + 1;
                }
            }
            let edits: Vec<(Range<usize>, &str)> = edits
                .iter()
                .map(|(bytes, with)| (bytes.clone(), with.as_str()))
                .collect();
            let edited = text.edit(&edits);
            assert!(follow(&mut rows, &base, &edited));
            check(&rows, &base, &text);
            look(&rows, &base, &text);
        }
    }

    #[test]
    fn changes_kept_through_edits_are_those_of_a_new_comparison() {
        // No line is there twice, so there is only one right answer.
        let base: String = (0..60).map(|n| format!("{n} quay;\n")).collect();
        let mut fresh = 0;
        let line = |_: &mut Dice| {
            fresh += 1;
            format!("ferry {fresh};\n")
        };
        edit_at_random(300, &base, line, |rows, base, text| {
            let wanted = compare(base, text);
            assert_eq!(rows.changes(), wanted);
            let new = Rows::new(Mode::Changed, wanted, text.lines());
            assert_eq!(rows.count_rows(), new.count_rows());
        });
    }

    #[test]
    fn changes_stay_true_where_many_lines_are_the_same() {
        let lines = ["}\n", "\n", "a\n", "b\r\n", "界"];
        let base: String = (0..60).map(|n| lines[n * 7 % 4]).collect();
        let line = |dice: &mut Dice| lines[dice.below(5)].to_owned();
        edit_at_random(1000, &base, line, |_, _, _| {});
    }

    #[test]
    fn what_is_too_much_for_a_frame_stands_as_one_change() {
        let base = Text::new("a\nb\nc\n");
        let mut text = base.clone();
        let mut rows = Rows::new(Mode::Changed, Vec::new(), 3);
        let paste = "x\n".repeat(AT_ONCE.0) + "b\n" + "y\n";
        let edited = text.edit(&[(2..4, &paste)]);
        assert!(!follow(&mut rows, &base, &edited));
        check(&rows, &base, &text);
        assert_eq!(rows.changes().len(), 1);
        assert_eq!(compare(&base, &text).len(), 2);

        // A new file has nothing to compare, however long it is.
        let nothing = Text::new("");
        let mut rows = Rows::new(Mode::Changed, compare(&nothing, &text), text.lines());
        let edited = text.edit(&[(9..9, "z\n")]);
        assert!(follow(&mut rows, &nothing, &edited));
        assert_eq!(rows.changes(), compare(&nothing, &text));
    }

    #[test]
    fn a_text_from_the_disk_differs_only_where_it_does() {
        let before = Text::new("a\nlet quay = 1;\nb\n界\n");
        let after = Text::new("new\na\nlet quays = 1;\nb\n界");
        let edited = between(&before, &after);
        assert_eq!(edited.after().version(), after.version());
        // The cursor behind the word that was changed, and in the last line.
        let moved = |at| edited.follow(at, crate::text::Keeps::After);
        assert_eq!(after.slice(0..moved(13)), "new\na\nlet quays = ");
        assert_eq!(moved(before.line(3).end), after.end());
        assert!(between(&before, &Text::new("a\nlet quay = 1;\nb\n界\n")).is_nothing());
    }

    #[test]
    fn a_cursor_on_a_line_an_agent_changes_stays_where_it_was() {
        let moved = |before: &str, after: &str, anchor, head| {
            let edited = between(&Text::new(before), &Text::new(after));
            let Selection { anchor, head } = Selection { anchor, head }.follow(&edited);
            (anchor, head)
        };
        // Before the word that is changed, in it, and after it.
        for (at, now) in [(4, 4), (6, 6), (8, 11), (12, 15)] {
            let (before, after) = ("let quay = 1;\n", "let harbour = 1;\n");
            assert_eq!(moved(before, after, at, at), (now, now));
        }
        // Lines after a last one without a line feed.
        assert_eq!(moved("abc", "abc\nmore\n", 3, 3), (3, 3));
        assert_eq!(moved("abc", "abc\nmore\n", 0, 3), (0, 3));
        // Other line endings, and a character that got another part.
        assert_eq!(moved("a\nb\n", "a\r\nb\r\n", 1, 3), (1, 4));
        assert_eq!(moved("e!\n", "e\u{301}!\n", 1, 1), (3, 3));
    }

    fn marked(removed: &str, added: &str) -> (Vec<String>, Vec<String>) {
        let (base, current) = (Text::new(removed), Text::new(added));
        let change = Hunk {
            base: 0..base.lines(),
            current: 0..current.lines(),
        };
        let words = words(&base, &current, &change);
        let cut = |text: &str, marks: &[Range<usize>]| -> Vec<String> {
            marks
                .iter()
                .map(|mark| text[mark.clone()].to_owned())
                .collect()
        };
        (cut(removed, &words.removed), cut(added, &words.added))
    }

    #[test]
    fn changed_words_are_whole_and_told_line_by_line() {
        let is = |removed: &[&str], added: &[&str]| {
            let own = |words: &[&str]| -> Vec<String> {
                words.iter().map(|word| (*word).to_owned()).collect()
            };
            (own(removed), own(added))
        };
        assert_eq!(
            marked("let left = quay_a(now);\n", "let left = quay_b(now);\n"),
            is(&["quay_a"], &["quay_b"])
        );
        // One mark over a comma between two of them.
        assert_eq!(
            marked("ferry.to(a, b, now);\n", "ferry.to(c, d, now);\n"),
            is(&["a, b"], &["c, d"])
        );
        // A new line beside a changed one is new as a whole.
        assert_eq!(marked("x = 1;\n", "y();\nx = 2;\n"), is(&["1"], &["2"]));
        assert_eq!(marked("a b\n", "a  b\n"), is(&[" "], &["  "]));
        assert_eq!(
            marked("a 👩 b c\n", "a 👩\u{200d}💻 b c\n"),
            is(&["👩"], &["👩\u{200d}💻"])
        );
        // The blanks at the start of a line are not marked.
        assert_eq!(marked("a(b);\n", "    a(b);\n"), is(&[], &[]));
        assert_eq!(marked("\t\tx = 1;\n", "\tx = 2;\n"), is(&["1"], &["2"]));
        assert_eq!(marked("6 => x,\n", "    0..6 => x,\n"), is(&[], &["0.."]));
        // Nothing in common, or nothing on one side.
        assert_eq!(marked("quay\n", "ferry\n"), is(&[], &[]));
        assert_eq!(marked("", "ferry\n"), is(&[], &[]));
    }

    /// Two places changed with a bracket between them, and in one of the texts
    /// there is a word at only one of the two.
    #[test]
    fn a_changed_word_alone_is_marked_without_the_bracket_beside_it() {
        for (one, other, in_one, in_other) in [
            (
                "pending: VecDeque::new(),\n",
                "pending: VecDeque::with_capacity(limit),\n",
                "new",
                "with_capacity(limit",
            ),
            (
                "let sum = (first);\n",
                "let sum = add(second);\n",
                "first",
                "add(second",
            ),
        ] {
            let is =
                |removed: &str, added: &str| (vec![removed.to_owned()], vec![added.to_owned()]);
            assert_eq!(marked(one, other), is(in_one, in_other));
            assert_eq!(marked(other, one), is(in_other, in_one));
        }
    }
}
