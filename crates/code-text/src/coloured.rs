//! The colours and names of a whole text, kept while it is edited.
//!
//! The lexer needs to know what a line starts inside of, and that depends on
//! every line above. So the background reads the text once and keeps the
//! [`State`] each line starts in; the view then colours only the lines in
//! sight. After an edit the background reads on from there until a line starts
//! as it did before. Until it has, what was known moves along with the text.

use std::{
    borrow::Cow,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    colour::{AHEAD, Class, Kind, Language, Place, Sink, State},
    text::{Edited, Text},
};

/// A line is read in pieces of so many bytes, and can be taken up again after
/// each.
const PIECE: usize = 1024;

/// The most of a line that is read to reach the bytes that are in sight. More
/// is only needed until the background has read a long line, which has no
/// colour until then.
const FAR: usize = 8 * PIECE;

/// How much of the text is taken out of the rope at once.
const BLOCK: usize = 64 << 10;

/// A text with its colours and names. A copy costs little, so the background
/// works on one.
#[derive(Clone, Debug)]
pub struct Coloured {
    language: Language,
    text: Text,
    /// The text that was read last, where the names stand. `None` before the
    /// first time.
    read: Option<Text>,
    /// The lines that start in another state than the one above, and that
    /// state. Most start in none, so these are few.
    states: Arc<Vec<(usize, State)>>,
    /// Where a long line can be taken up again, as bytes of the text.
    pieces: Arc<Vec<(usize, Place)>>,
    names: Arc<Vec<Name>>,
    /// The lines edited since the text was read. The first of them is known
    /// to start in its state, and those below are right if the first one below
    /// is.
    edited: Option<Range<usize>>,
}

/// Something the text defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    /// What it stands for.
    pub kind: Kind,
    /// Its lines, from the one with the name to the last that belongs to it.
    pub lines: Range<usize>,
    /// Where the name stands in the text that was read.
    at: Range<usize>,
    indent: usize,
    /// The name this one is inside of, by its number.
    outer: Option<usize>,
}

impl Coloured {
    /// A text without colours, until it was read.
    pub fn new(language: Language, text: &Text) -> Self {
        Self {
            language,
            text: text.clone(),
            read: None,
            states: Arc::new(vec![(0, State::default())]),
            pieces: Arc::default(),
            names: Arc::default(),
            edited: Some(0..text.lines().max(1)),
        }
    }

    /// Whether [`Coloured::read`] has something to do.
    pub fn wants_reading(&self) -> bool {
        self.edited.is_some()
    }

    /// Read what was edited. This belongs in the background, on a copy, and
    /// gives `None` once `cancel` is set.
    pub fn read(&self, cancel: &AtomicBool) -> Option<Self> {
        let Some(edited) = &self.edited else {
            return Some(self.clone());
        };
        let text = &self.text;
        // A name is told by what follows it, also on the next lines.
        let before = text.start_of(edited.start).saturating_sub(AHEAD + 1);
        let mut line = text.line_of(before).min(edited.start);
        let mut at = text.start_of(line);
        let mut state = state_at(&self.states, line);
        let above = self.states.partition_point(|(first, _)| *first <= line);
        let mut states = self.states[..above].to_vec();
        let above = self.pieces.partition_point(|(piece, _)| *piece < at);
        let mut pieces = self.pieces[..above].to_vec();
        let above = self.names.partition_point(|name| name.lines.start < line);
        let mut names = self.names[..above].to_vec();

        let mut window = Window::new(text);
        while at < text.end() {
            let (bytes, below) = window.line(at);
            let mut place = Place::start(state);
            let mut done = 0;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let rest = &bytes[done..];
                let mut found = Found {
                    names: &mut names,
                    line,
                    at: at + done,
                };
                done += self
                    .language
                    .piece(&mut place, rest, below, PIECE, &mut found);
                if done == bytes.len() {
                    break;
                }
                // An escape in a shell's code can end inside a character,
                // where no text can be cut.
                if bytes[done] & 0xc0 != 0x80 {
                    pieces.push((at + done, place));
                }
            }
            at += bytes.len() + 1;
            line += 1;
            state = place.state();
            push(&mut states, line, state);
            if line >= edited.end && state_at(&self.states, line) == state {
                // All below is as it was.
                let below = self.states.partition_point(|(first, _)| *first <= line);
                states.extend_from_slice(&self.states[below..]);
                // One that an edit moved to the start of a line is none.
                let below = self.pieces.partition_point(|(piece, _)| *piece <= at);
                pieces.extend_from_slice(&self.pieces[below..]);
                let old = self.read.as_ref().map_or(0, Text::end);
                // By where they stood: names whose lines were taken out can
                // have been moved to this one.
                let below = self
                    .names
                    .partition_point(|name| name.at.start + text.end() < at + old);
                let longer = text.end() as isize - old as isize;
                names.extend(self.names[below..].iter().cloned().map(|mut name| {
                    name.at.start = name.at.start.strict_add_signed(longer);
                    name.at.end = name.at.end.strict_add_signed(longer);
                    name
                }));
                break;
            }
        }
        nest(self.language, text, &states, &mut names, cancel)?;
        Some(Self {
            language: self.language,
            text: text.clone(),
            read: Some(text.clone()),
            states: Arc::new(states),
            pieces: Arc::new(pieces),
            names: Arc::new(names),
            edited: None,
        })
    }

    /// Take what the background read. Returns `false` if that was another
    /// text than the one there is now.
    pub fn take(&mut self, read: &Self) -> bool {
        let same = read.text.version() == self.text.version();
        if same {
            self.clone_from(read);
        }
        same
    }

    /// Move everything through an edit of the text.
    pub fn follow(&mut self, edited: &Edited) {
        debug_assert_eq!(edited.before().version(), self.text.version());
        self.text = edited.after().clone();
        let edits = edited.lines();
        let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
            return;
        };
        let (mut start, mut end) = (first.0.start, last.1.end);
        if let Some(earlier) = &self.edited {
            start = start.min(earlier.start);
            if earlier.end > last.0.end {
                end = earlier.end - last.0.end + last.1.end;
            }
        }
        // Where lines were only taken out, the one below has a new start.
        self.edited = Some(start..end.max(last.1.start + 1));

        if !self.pieces.is_empty() {
            let pieces = self.pieces.iter();
            let moved = pieces.filter_map(|(at, place)| Some((edited.kept(*at)?, *place)));
            self.pieces = Arc::new(moved.collect());
        }
        if edits.iter().any(|(old, new)| old.len() != new.len()) {
            self.states = Arc::new(moved(&self.states, &edits));
            let names = self.names.iter().cloned().map(|mut name| {
                name.lines =
                    moved_line(&edits, name.lines.start)..moved_line(&edits, name.lines.end);
                name
            });
            self.names = Arc::new(names.collect());
        }
    }

    /// Give `out` the colours of some bytes of a line, as bytes of that line.
    /// None before the text was read, or where a long line was just edited.
    pub fn spans(&self, line: usize, bytes: Range<usize>, out: &mut impl Sink) {
        let Range { start, end } = self.text.line(line);
        let (from, to) = (start + bytes.start, (start + bytes.end).min(end));
        if self.read.is_none() || from >= to {
            return;
        }
        let next = self.pieces.partition_point(|(at, _)| *at <= from);
        let piece = next.checked_sub(1).map(|piece| self.pieces[piece]);
        let (at, mut place) = piece
            .filter(|(at, _)| *at > start)
            .unwrap_or_else(|| (start, Place::start(state_at(&self.states, line))));
        if from - at > FAR {
            return;
        }
        let text = self.text.slice(at..self.past(to, end));
        let next = self.text.start_of(line + 1);
        let below = if at + text.len() == end {
            self.text.slice(next..self.past(next, self.text.end()))
        } else {
            Cow::Borrowed("")
        };
        let mut out = Clip {
            out,
            at: at - start,
            within: bytes.start..to - start,
        };
        let (text, below) = (text.as_bytes(), below.as_bytes());
        self.language
            .piece(&mut place, text, below, to - at, &mut out);
    }

    /// What a line starts inside of, `None` before the text was read. After an
    /// edit it is what was known, until the text is read again.
    pub fn state(&self, line: usize) -> Option<State> {
        self.read.as_ref().map(|_| state_at(&self.states, line))
    }

    /// The language a line is in: the file's, or in Markdown the one of the
    /// fence around it. `None` if that is not known. After an edit it goes by
    /// what was known, like [`Coloured::state`].
    pub fn language(&self, line: usize) -> Option<Language> {
        let Range { start, end } = self.text.line(line);
        let text = self.text.slice(start..self.past(start, end));
        let state = state_at(&self.states, line);
        self.language.of_line(state, text.as_bytes())
    }

    /// The end of what the lexer looks at past a byte, in whole characters.
    fn past(&self, byte: usize, end: usize) -> usize {
        if end - byte <= AHEAD + 4 {
            end
        } else {
            self.text.whole(byte + AHEAD + 4)
        }
    }

    /// The innermost name whose lines come from above and go on in this one.
    pub fn around(&self, line: usize) -> Option<&Name> {
        let above = self.names.partition_point(|name| name.lines.start < line);
        let mut name = &self.names[above.checked_sub(1)?];
        // What is around a line is around every name between the two as well.
        while !name.lines.contains(&line) {
            name = &self.names[name.outer?];
        }
        Some(name)
    }

    /// How a name reads.
    pub fn text_of(&self, name: &Name) -> Cow<'_, str> {
        let text = self.read.as_ref().unwrap_or(&self.text);
        text.slice(name.at.clone())
    }
}

/// The state a line starts in.
fn state_at(states: &[(usize, State)], line: usize) -> State {
    let next = states.partition_point(|(first, _)| *first <= line);
    states[next - 1].1
}

/// Say that the lines from `line` on start in a state. What was said of them
/// before is gone.
fn push(states: &mut Vec<(usize, State)>, line: usize, state: State) {
    while states.last().is_some_and(|(first, _)| *first >= line) {
        states.pop();
    }
    if states.last().is_none_or(|(_, last)| *last != state) {
        states.push((line, state));
    }
}

/// The states after an edit of some lines. The first line of each edit starts
/// as it did, all below it as they were, and those between as the first below.
fn moved(states: &[(usize, State)], edits: &[(Range<usize>, Range<usize>)]) -> Vec<(usize, State)> {
    let mut moved = Vec::with_capacity(states.len() + edits.len());
    let (mut rest, mut longer) = (states, 0);
    for (old, new) in edits {
        let above = rest.partition_point(|(line, _)| *line <= old.start);
        for (line, state) in &rest[..above] {
            push(&mut moved, line.strict_add_signed(longer), *state);
        }
        // Without lines put in, the line that starts there is the one below.
        let below = old.end + usize::from(new.is_empty());
        push(&mut moved, new.start + 1, state_at(states, below));
        rest = &states[states.partition_point(|(line, _)| *line <= below)..];
        longer = new.end as isize - old.end as isize;
    }
    for (line, state) in rest {
        push(&mut moved, line.strict_add_signed(longer), *state);
    }
    moved
}

fn moved_line(edits: &[(Range<usize>, Range<usize>)], line: usize) -> usize {
    let next = edits.partition_point(|(old, _)| old.start <= line);
    match next.checked_sub(1).map(|edit| &edits[edit]) {
        None => line,
        Some((old, new)) if line >= old.end => line - old.end + new.end,
        Some((old, new)) => (line - old.start + new.start).min(new.end),
    }
}

/// Find the last line of every name, and the name it is inside of. This goes
/// by how far lines are indented, and by the level of headings, so it takes
/// all of the text, but no lexer.
fn nest(
    language: Language,
    text: &Text,
    states: &[(usize, State)],
    names: &mut [Name],
    cancel: &AtomicBool,
) -> Option<()> {
    let mut window = Window::new(text);
    let mut open: Vec<usize> = Vec::new();
    let (mut at, mut line, mut next, mut last) = (0, 0, 0, 0);
    let mut state = 0;
    while at < text.end() && (next < names.len() || !open.is_empty()) {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (bytes, _) = window.line(at);
        at += bytes.len() + 1;
        while states
            .get(state + 1)
            .is_some_and(|(first, _)| *first <= line)
        {
            state += 1;
        }
        let blanks = bytes.iter().take_while(|byte| matches!(byte, b' ' | b'\t'));
        let indent = blanks.count();
        let code = &bytes[indent..];
        let in_code = states[state].1.in_code();
        // Lines are often commented out at the very left, so a comment is
        // taken for a blank line.
        let comment = language.line_comment();
        let comment = in_code && comment.is_some_and(|sign| code.starts_with(sign));
        if !comment && !code.trim_ascii_end().is_empty() {
            let named = names.get(next).filter(|name| name.lines.start == line);
            let heading = named.filter(|name| name.kind == Kind::Heading);
            let (named, level) = (named.is_some(), heading.map(|name| name.indent));
            // A line can start in a fence and end it.
            if in_code || level.is_some() {
                let closes = closes(language, code);
                open.retain(|name| {
                    let name = &mut names[*name];
                    let ends = match name.kind {
                        Kind::Heading => level.is_some_and(|level| level <= name.indent),
                        // A table goes on up to the next one.
                        Kind::Section => named,
                        _ => indent < name.indent || (indent == name.indent && !closes),
                    };
                    if ends {
                        name.lines.end = last;
                    }
                    !ends
                });
            }
            while let Some(name) = names.get_mut(next)
                && name.lines.start == line
            {
                name.outer = open.last().copied();
                open.push(next);
                next += 1;
            }
            last = line + 1;
        }
        line += 1;
    }
    for name in open {
        names[name].lines.end = last;
    }
    Some(())
}

/// Whether a line that stands as far left as a definition still belongs to it:
/// the end of its arguments, or the start or end of its body.
fn closes(language: Language, code: &[u8]) -> bool {
    language.is_clause(code.trim_ascii_end())
        || matches!(code.first(), Some(b')' | b']' | b'}' | b'{'))
}

/// Keeps the names of a piece of a line.
struct Found<'a> {
    names: &'a mut Vec<Name>,
    line: usize,
    /// Where the piece starts in the text.
    at: usize,
}

impl Sink for Found<'_> {
    fn span(&mut self, _: Range<usize>, _: Class) {}

    fn name(&mut self, range: Range<usize>, kind: Kind, indent: usize) {
        self.names.push(Name {
            kind,
            lines: self.line..self.line + 1,
            at: self.at + range.start..self.at + range.end,
            indent,
            outer: None,
        });
    }
}

/// Hands on the colours that are asked for.
struct Clip<'a, S> {
    out: &'a mut S,
    /// Where the piece starts in its line.
    at: usize,
    /// The bytes of the line that are asked for.
    within: Range<usize>,
}

impl<S: Sink> Sink for Clip<'_, S> {
    fn span(&mut self, range: Range<usize>, class: Class) {
        let start = (self.at + range.start).max(self.within.start);
        let end = (self.at + range.end).min(self.within.end);
        if start < end {
            self.out.span(start..end, class);
        }
    }

    fn name(&mut self, _: Range<usize>, _: Kind, _: usize) {}
}

/// Reads a text line by line. The lexer wants each in one piece, and one at a
/// time out of the rope would be slow.
struct Window<'a> {
    text: &'a Text,
    start: usize,
    held: Cow<'a, str>,
}

impl<'a> Window<'a> {
    fn new(text: &'a Text) -> Self {
        Self {
            text,
            start: 0,
            held: Cow::Borrowed(""),
        }
    }

    /// The line that starts at a byte, without its line feed, and what follows
    /// that, at least [`AHEAD`] bytes or up to the end.
    fn line(&mut self, from: usize) -> (&[u8], &[u8]) {
        let mut least = 1;
        let end = loop {
            self.hold(from, least);
            let held = &self.held.as_bytes()[from - self.start..];
            let all = from + held.len() == self.text.end();
            match memchr::memchr(b'\n', held) {
                Some(end) if all || held.len() > end + AHEAD => break end,
                None if all => break held.len(),
                Some(end) => least = end + 1 + AHEAD,
                None => least = held.len() * 2,
            }
        };
        let held = &self.held.as_bytes()[from - self.start..];
        (&held[..end], held.get(end + 1..).unwrap_or_default())
    }

    /// Have at least so many bytes from the start of a line on, or all there
    /// are.
    fn hold(&mut self, from: usize, least: usize) {
        let end = self.text.end();
        let missing = self.start + self.held.len() < end.min(from + least);
        if missing || from < self.start {
            // A character has up to four bytes.
            let to = from + least.max(BLOCK) + 4;
            let to = if to < end { self.text.whole(to) } else { end };
            self.held = self.text.slice(from..to);
            self.start = from;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(language: Language, text: &Text) -> Coloured {
        let new = Coloured::new(language, text);
        new.read(&AtomicBool::new(false)).unwrap()
    }

    /// The colours of some bytes of a line, a letter or a blank for each.
    fn drawn(coloured: &Coloured, line: usize, bytes: Range<usize>) -> String {
        struct Drawn(Range<usize>, Vec<u8>);
        impl Sink for Drawn {
            fn span(&mut self, range: Range<usize>, class: Class) {
                let Range { start, end } = range;
                assert!(self.0.start <= start && start < end && end <= self.0.end);
                let letter = format!("{class:?}").as_bytes()[0];
                self.1[start - self.0.start..end - self.0.start].fill(letter);
            }

            fn name(&mut self, _: Range<usize>, _: Kind, _: usize) {}
        }
        let mut out = Drawn(bytes.clone(), vec![b' '; bytes.len()]);
        coloured.spans(line, bytes, &mut out);
        String::from_utf8(out.1).unwrap()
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
    fn what_is_kept_through_edits_is_what_a_new_text_would_have() {
        let long = "x = '\\é' + 'é'; ".repeat(90);
        let pieces = [
            "\n",
            "\n\n",
            "}\n",
            "{",
            "fn a(\n",
            ") {\n",
            "  b(c) {\n",
            "function d() {\n",
            "    def e(f):\n",
            "const G = (\n",
            "`",
            "${",
            "\"",
            "\"\"\"",
            "/*",
            "*/",
            "<p>",
            "</p>\n",
            "é",
            "\r\n",
            "~~~js\n",
            "~~~\n",
            "> ",
            "- ",
            "# é\n",
            "---\n",
            "*é* ",
            "[b](c) ",
            "<!--",
            "a: |\n",
            &long,
        ];
        for language in [
            Language::Rust,
            Language::Script,
            Language::Python,
            Language::Markdown,
            Language::Yaml,
        ] {
            let mut dice = Dice(33);
            let mut text = Text::new("");
            let mut kept = Coloured::new(language, &text);
            for _ in 0..500 {
                let end = text.end();
                let start = text.whole(dice.below(end + 1));
                // Now and then most of it, so it does not only grow.
                let length = [0, 0, 3, 40, end][dice.below(5) * usize::from(dice.below(3) > 0)];
                let last = text.whole((start + length).min(end));
                let count = dice.below(6);
                let with: String = (0..count).map(|_| pieces[dice.below(31)]).collect();
                kept.follow(&text.edit(&[(start..last, &with)]));
                // The view asks before the background has read anything.
                for line in 0..text.lines().min(9) {
                    let line_end = text.line(line).len();
                    drawn(&kept, line, line_end / 2..line_end);
                }
                if dice.below(3) == 0 {
                    continue;
                }
                kept = kept.read(&AtomicBool::new(false)).unwrap();
                assert!(!kept.wants_reading());
                let new = whole(language, &text);
                assert_eq!(kept.states, new.states);
                assert_eq!(kept.pieces, new.pieces);
                assert_eq!(kept.names, new.names);
            }
        }
    }

    fn arounds(language: Language, text: &str) -> Vec<String> {
        let coloured = whole(language, &Text::new(text));
        (0..text.lines().count())
            .map(|line| {
                let name = coloured.around(line);
                name.map_or(String::new(), |name| coloured.text_of(name).into_owned())
            })
            .collect()
    }

    #[test]
    fn a_name_is_around_its_lines_and_no_others() {
        // Not the call after it, over many lines, nor the blank line between.
        let text = "fn a(\n    b: u8,\n) {\n    r#\"\ntext\n\"#;\n}\n\ncall(\n    1,\n);\n";
        assert_eq!(
            arounds(Language::Rust, text),
            ["", "a", "a", "a", "a", "a", "a", "", "", "", ""]
        );
        let text = "impl A {\n    fn b()\n    where\n        C: D,\n    {\n        e();\n    }\n\n    \
                    const F: u8 = 1;\n}\nstatic G: u8 = 1;\n";
        assert_eq!(
            arounds(Language::Rust, text),
            ["", "A", "b", "b", "b", "b", "b", "A", "A", "A", ""]
        );
        let text = "class A:\n    def b(self):\n        \"\"\"c\nd\n        \"\"\"\n\n        \
                    return 1\n\n    e = 2\nf = 3\n";
        assert_eq!(
            arounds(Language::Python, text),
            ["", "A", "b", "b", "b", "b", "b", "A", "A", ""]
        );
        // Lines commented out at the very left, and the comment of what is next.
        let text = "fn a() {\n//  b();\n    c();\n}\n// D.\nfn d() {}\n";
        assert_eq!(arounds(Language::Rust, text), ["", "a", "a", "a", "", ""]);
        let text = "def a():\n#   b()\n    c()\n# D.\ndef d():\n    e()\n";
        assert_eq!(arounds(Language::Python, text), ["", "a", "a", "", "", "d"]);
        let text = "a = 1\n[b]\nc = [\n  1,\n]\n[d]\ne = 2\n";
        assert_eq!(
            arounds(Language::Toml, text),
            ["", "", "b", "b", "b", "", "d"]
        );
    }

    #[test]
    fn a_name_is_not_cut_inside_a_character() {
        // Longer than the lexer looks ahead, so only its start is known.
        let long = "é".repeat(600);
        let names = arounds(Language::Rust, &format!("impl {long} {{\n    a\n}}\n"));
        assert!(!names[1].is_empty() && long.starts_with(&names[1]));
    }

    #[test]
    fn a_character_behind_a_backslash_is_no_name() {
        let names = arounds(Language::Shell, "\\é() {\n    a\n}\n");
        assert_eq!(names, ["", "", ""]);
    }

    #[test]
    fn a_heading_goes_on_to_the_next_of_its_level() {
        // The second ends a string in a fence that was never closed.
        let text = "# A\na\n## B\n- ~~~js\n  `c\n## D ##\ne\n\n# E\n";
        assert_eq!(
            arounds(Language::Markdown, text),
            ["", "A", "A", "B", "B", "A", "D", "", ""]
        );
    }

    #[test]
    fn colours_and_names_move_until_the_text_is_read_again() {
        let mut text = Text::new("a();\n/* b\nc */\nfn d() {\n    e();\n}\n");
        let mut kept = Coloured::new(Language::Rust, &text);
        assert_eq!(drawn(&kept, 0, 0..4), "    ", "not read yet");
        kept = whole(Language::Rust, &text);
        assert_eq!(drawn(&kept, 0, 0..4), "FPPP");
        let late = kept.clone();

        kept.follow(&text.edit(&[(0..0, "x\ny\n")]));
        assert_eq!(drawn(&kept, 4, 0..4), "CCCC");
        assert_eq!(kept.text_of(kept.around(6).unwrap()), "d");
        assert!(!kept.take(&late));
        assert!(kept.wants_reading());
        assert!(kept.read(&AtomicBool::new(true)).is_none(), "cancelled");
        let read = kept.read(&AtomicBool::new(false)).unwrap();
        assert!(kept.take(&read));
        assert_eq!(kept.text_of(kept.around(6).unwrap()), "d");
    }

    #[test]
    fn a_line_says_what_it_starts_inside_of() {
        let mut text = Text::new("a();\n/* b\nc */\nd();\n");
        let mut kept = Coloured::new(Language::Rust, &text);
        assert_eq!(kept.state(2), None, "not read yet");
        kept = whole(Language::Rust, &text);
        let in_code = |kept: &Coloured| -> Vec<bool> {
            let states = (0..4).map(|line| kept.state(line).unwrap());
            states.map(State::in_code).collect()
        };
        assert_eq!(in_code(&kept), [true, true, false, true]);
        kept.follow(&text.edit(&[(0..5, "")]));
        assert_eq!(in_code(&kept), [true, false, true, true]);
    }

    #[test]
    fn a_line_says_which_language_it_is_in() {
        let text = "a\n> ~~~~md\n> ~~~js\n> b\n> ~~~\n> ~~~~\n~~~what\nc\n~~~\n";
        let kept = whole(Language::Markdown, &Text::new(text));
        for line in 0..9 {
            let language = match line {
                3 => Some(Language::Script),
                7 => None,
                _ => Some(Language::Markdown),
            };
            assert_eq!(kept.language(line), language, "{line}");
        }
    }

    /// Of a long line the view sees only the start, and must find in it what
    /// the background found in all of it.
    #[test]
    fn a_line_too_long_to_be_seen_whole_opens_and_closes_no_fence() {
        let long = " ".repeat(2 * AHEAD);
        let text = Text::new(&format!("~~~js{long}\nlet\n~~~js\n~~~{long}\nlet\n"));
        let kept = whole(Language::Markdown, &text);
        assert_eq!(drawn(&kept, 0, 0..5), "     ");
        assert_eq!(drawn(&kept, 1, 0..3), "   ");
        assert_eq!(drawn(&kept, 2, 0..5), "PPPTT");
        assert_eq!(drawn(&kept, 3, 0..3), "PPP");
        assert_eq!(kept.language(3), Some(Language::Script));
        assert_eq!(drawn(&kept, 4, 0..3), "KKK");
    }

    #[test]
    fn a_name_that_was_taken_out_is_gone() {
        for (bytes, left) in [(0..20, "c"), (0..10, "bc"), (10..20, "ac")] {
            let mut text = Text::new("fn a() {}\nfn b() {}\nfn c() {}\n");
            let mut kept = whole(Language::Rust, &text);
            kept.follow(&text.edit(&[(bytes, "")]));
            kept = kept.read(&AtomicBool::new(false)).unwrap();
            let names = kept.names.iter().map(|name| kept.text_of(name));
            assert_eq!(names.collect::<String>(), left);
        }
    }

    #[test]
    fn a_long_line_has_its_colours_wherever_the_view_is() {
        let line = "f('é', `g${h}`); ".repeat(2000);
        let mut text = Text::new(&format!("/*\n*/ {line}\n"));
        let mut kept = whole(Language::Script, &text);
        let unit = drawn(&kept, 1, 3..3 + line.len() / 2000);
        assert_eq!(unit, "FPSSSSP SSPP PSPP ");
        for n in [1, 60, 999, 1999] {
            let start = 3 + n * unit.len();
            assert_eq!(drawn(&kept, 1, start..start + unit.len()), unit, "{n}");
        }
        // A letter typed in it leaves what is far below it as it was.
        let at = text.start_of(1) + 3;
        kept.follow(&text.edit(&[(at..at, "x")]));
        let start = 4 + 1999 * unit.len();
        assert_eq!(drawn(&kept, 1, start..start + unit.len()), unit);
        // Its pieces would all end inside a character.
        let text = Text::new(&format!("\"{}\"", "🚢".repeat(5000)));
        let kept = whole(Language::Json, &text);
        assert_eq!(drawn(&kept, 0, 19_997..20_002), "SSSSS");
    }
}
