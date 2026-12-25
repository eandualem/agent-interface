//! Markdown. What a line is follows from the marks it starts with, which are
//! read here; its text is read in `inline`. A fence names the language in it,
//! and what a file can say about itself before its text is YAML.

mod inline;

use std::ops::Range;

use inline::{closing_bracket, destination};

use super::{PLAIN, Rules, named};
use crate::colour::{
    AHEAD, Class, Kind, Language,
    scanner::{Lexer, blank},
    state::{Mode, State},
};

pub(super) static RULES: Rules = Rules {
    endings: &["md", "markdown", "mdown", "mkd", "mdx"],
    block_comment: Some(COMMENT),
    guest_goes_on,
    line_starts,
    line_ends,
    token,
    mode: inline::text,
    ..PLAIN
};

const COMMENT: (&[u8], &[u8]) = (b"<!--", b"-->");

/// How far into a line its quote and list marks are looked for. Even with one
/// Markdown in another, all of them are among what the view sees of a line.
const MARKS: usize = AHEAD / 4;

/// The most quote marks that are counted.
const QUOTES: usize = 15;

/// The furthest right a margin is kept.
const MARGIN: usize = 0x3f;

/// The text of a line is a heading. Like all that is said of such text, this
/// is gone at the end of its line.
const HEADING: u32 = 1;
/// The text of a line is a row of a table.
const TABLE: u32 = 2;

/// What is kept from line to line.
#[derive(Clone, Copy)]
struct Block {
    /// The first line was read, which alone can start the YAML. In the YAML:
    /// its first key was.
    begun: bool,
    /// How many quote marks the line has.
    quotes: usize,
    /// The column where the text of the innermost list item starts, counted
    /// after the quote marks. 0 outside a list.
    margin: usize,
    /// The margin of the list item the quote stands in, 0 for none. It is the
    /// margin again once the quote ends.
    item: usize,
    /// The fence around. In a guest without one, that is the YAML.
    fence: Option<Fence>,
}

#[derive(Clone, Copy)]
struct Fence {
    sign: u8,
    /// How many signs it takes to close it.
    length: usize,
    /// How far right of the margin it stands, at most 3.
    indent: usize,
}

impl Block {
    fn of(lexer: &Lexer<'_>) -> Self {
        let kept = lexer.place.state.guests.kept() as usize;
        let length = kept >> 16 & 0x3f;
        Self {
            begun: kept >> 25 != 0,
            quotes: kept & 0xf,
            margin: kept >> 4 & MARGIN,
            item: kept >> 10 & MARGIN,
            fence: (length > 0).then_some(Fence {
                sign: if kept >> 22 & 1 == 0 { b'`' } else { b'~' },
                length,
                indent: kept >> 23 & 3,
            }),
        }
    }

    fn keep(self, lexer: &mut Lexer<'_>) {
        let (margin, item) = (self.margin.min(MARGIN), self.item.min(MARGIN));
        let begun = usize::from(self.begun);
        let mut kept = self.quotes | margin << 4 | item << 10 | begun << 25;
        if let Some(fence) = self.fence {
            let tilde = usize::from(fence.sign == b'~');
            kept |= fence.length.min(0x3f) << 16 | tilde << 22 | fence.indent << 23;
        }
        lexer.place.state.guests.keep(kept as u32);
    }
}

/// Read the marks a line starts with: of quotes, then of lists, then what tells
/// the kind of the line.
fn line_starts(lexer: &mut Lexer<'_>) {
    if lexer.place.state.mode() != Mode::Code {
        // A comment goes on.
        return;
    }
    let mut block = Block::of(lexer);
    if !block.begun && yaml_mark(lexer, &[b"---"]) {
        block.keep(lexer);
        lexer.place.state.guests.let_in(Some(Language::Yaml));
        return;
    }
    block.begun = true;
    // What stands here is in no list item with a margin further right.
    let most = |start: usize| if start < 2 { 0 } else { start };
    let marks = &lexer.text[..lexer.text.len().min(MARKS)];
    let (count, end) = quotes(marks, QUOTES);
    read_quotes(lexer, end);
    if count > block.quotes {
        let (_, around) = quotes(marks, block.quotes);
        let (_, start) = indentation(&marks[around..], 0, usize::MAX);
        let item = block.margin.min(most(start));
        if item > 0 || block.quotes == 0 {
            block.item = item;
        }
        block.margin = 0;
    } else if count < block.quotes {
        block.margin = block.item;
        if count == 0 {
            block.item = 0;
        }
    }
    block.quotes = count;
    let mut argument = 0;
    // Where the last list mark ends, 0 before the first.
    let mut column = 0;
    loop {
        let (blanks, start) = indentation(&marks[lexer.at..], column, usize::MAX);
        let at = lexer.at + blanks;
        let empty = marks[at..].trim_ascii().is_empty();
        if column > 0 {
            // An item that starts with nothing or with code has its text right
            // after the mark.
            let near = !empty && start <= column + 4;
            block.margin = if near { start } else { column + 1 };
        } else if !empty {
            block.margin = block.margin.min(most(start));
        }
        block.keep(lexer);
        if empty || start > block.margin + 3 {
            break;
        }
        if fence_opens(lexer, at, start - block.margin, block) || comment_opens(lexer, at) {
            return;
        }
        if column > 0 && is_task(&marks[at..]) {
            lexer.at = at + 3;
            lexer.emit(at, Class::Number);
            break;
        }
        if line_of_marks(lexer, at) || definition(lexer, at) {
            break;
        }
        if heading_starts(lexer, at) {
            argument = HEADING;
            break;
        }
        if marks[at] == b'|' {
            argument = TABLE;
            break;
        }
        let Some(length) = list_mark(&marks[at..]) else {
            let text = column == 0 && block.quotes == 0 && block.margin == 0;
            if text && is_underlined(lexer, at) {
                argument = HEADING;
            }
            break;
        };
        lexer.at = at + length;
        lexer.emit(at, Class::Number);
        column = start + length;
    }
    lexer.place.state = lexer.place.state.with(Mode::Text, 0, argument);
}

fn line_ends(lexer: &mut Lexer<'_>) {
    if lexer.place.state.mode() == Mode::Text {
        lexer.place.state = State::start(lexer.place.state.guests);
    }
}

/// Go on with text after a comment.
fn token(lexer: &mut Lexer<'_>, _: u8) -> bool {
    lexer.place.state = lexer.place.state.with(Mode::Text, 0, 0);
    true
}

/// Read the marks of a heading at `at` and say what it is called. False if
/// none starts there.
fn heading_starts(lexer: &mut Lexer<'_>, at: usize) -> bool {
    let line = &lexer.text[at..];
    let level = line.iter().take_while(|byte| **byte == b'#').count();
    let alone = line.get(level).is_none_or(|next| blank(*next));
    if !((1..=6).contains(&level) && alone) {
        return false;
    }
    lexer.at = at + level;
    lexer.emit(at, Class::Punctuation);
    lexer.at = lexer.run(lexer.at, blank);
    let mut name = lexer.text[lexer.at..].trim_ascii_end();
    // It can have marks at its end too.
    let marks = name.iter().rev().take_while(|byte| **byte == b'#').count();
    let before = &name[..name.len() - marks];
    if before.last().is_none_or(|last| blank(*last)) {
        name = before.trim_ascii_end();
    }
    if lexer.place.short && !name.is_empty() {
        let name = lexer.at..lexer.at + name.len();
        lexer.out.name(name, Kind::Heading, level);
    }
    true
}

/// Whether the text at `at` is a heading by the line below it. If so, say what
/// it is called.
fn is_underlined(lexer: &mut Lexer<'_>, at: usize) -> bool {
    let below = &lexer.below[..lexer.below.len().min(AHEAD)];
    let line = below
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    let (blanks, start) = indentation(line, 0, usize::MAX);
    let line = line[blanks..].trim_ascii_end();
    if !lexer.place.short || start > 3 || line.len() < 3 {
        return false;
    }
    let level = match line[0] {
        b'=' => 1,
        b'-' => 2,
        _ => return false,
    };
    if line.iter().any(|byte| *byte != line[0]) {
        return false;
    }
    let name = at..lexer.text.trim_ascii_end().len();
    lexer.out.name(name, Kind::Heading, level);
    true
}

/// Read the line from `at` on if it is one mark: a rule, or the line below a
/// heading or below the head of a table.
fn line_of_marks(lexer: &mut Lexer<'_>, at: usize) -> bool {
    if !lexer.place.short {
        return false;
    }
    let line = &lexer.text[at..];
    let sign = line[0];
    let all = |signs: &[u8]| line.iter().all(|byte| blank(*byte) || signs.contains(byte));
    let often = line.iter().filter(|byte| **byte == sign).count() >= 3;
    let rule = matches!(sign, b'-' | b'*' | b'_' | b'=') && often && all(&[sign]);
    let table = line.contains(&b'|') && line.contains(&b'-') && all(b"|-:");
    if !(rule || table) {
        return false;
    }
    lexer.at = lexer.text.len();
    lexer.emit(at, Class::Punctuation);
    true
}

/// Read what says at `at` where the links of a name go, as `[name]: address`,
/// or the mark of a footnote.
fn definition(lexer: &mut Lexer<'_>, at: usize) -> bool {
    let text = lexer.text;
    if !lexer.place.short || text[at] != b'[' {
        return false;
    }
    let Some(close) = closing_bracket(text, at + 1) else {
        return false;
    };
    if text.get(close + 1) != Some(&b':') {
        return false;
    }
    if text[at + 1] == b'^' {
        lexer.at = close + 2;
        lexer.emit(at, Class::Punctuation);
        return true;
    }
    if destination(text, close + 2) < text.len() {
        return false;
    }
    lexer.at = at + 1;
    lexer.emit(at, Class::Punctuation);
    lexer.at = close;
    lexer.emit(at + 1, Class::Link);
    lexer.at = close + 2;
    lexer.emit(close, Class::Punctuation);
    let address = lexer.run(lexer.at, blank);
    lexer.at = text.len();
    lexer.emit(address, Class::String);
    true
}

/// Read the start of a comment at `at`, which can go on over many lines. One
/// that starts later in a line has to end in it.
fn comment_opens(lexer: &mut Lexer<'_>, at: usize) -> bool {
    let opens = lexer.text[at..].starts_with(COMMENT.0);
    if opens {
        lexer.at = at;
        lexer.open(Mode::Comment, 0, 1, COMMENT.0.len());
    }
    opens
}

/// Read the line if it is one of `marks`, which start and end the YAML.
fn yaml_mark(lexer: &mut Lexer<'_>, marks: &[&[u8]]) -> bool {
    let is_mark = lexer.place.short && marks.contains(&lexer.text.trim_ascii_end());
    if is_mark {
        lexer.at = lexer.text.len();
        lexer.emit(0, Class::Punctuation);
    }
    is_mark
}

/// Whether the YAML goes on in this line. A file can also start with a rule, so
/// only comments may come before the first key, and it ends too where something
/// else than a key or a list stands at the left.
fn yaml_goes_on(lexer: &mut Lexer<'_>, block: Block) -> bool {
    if yaml_mark(lexer, &[b"---", b"..."]) {
        return false;
    }
    let marks = &lexer.text[..lexer.text.len().min(MARKS)];
    if !block.begun && marks.trim_ascii_start().starts_with(b"#") {
        return true;
    }
    let ends_key = |pair: &[u8]| pair[0] == b':' && blank(pair[1]);
    let has_key = marks.ends_with(b":") || marks.windows(2).any(ends_key);
    let is_part = |first: &u8| blank(*first) || b"#-\"']}".contains(first);
    let goes_on = has_key || (block.begun && marks.first().is_none_or(is_part));
    let read = Block {
        begun: true,
        ..block
    };
    read.keep(lexer);
    goes_on
}

/// Whether the guest goes on in this line.
fn guest_goes_on(lexer: &mut Lexer<'_>) -> bool {
    let block = Block::of(lexer);
    let goes_on = match block.fence {
        Some(fence) => fence_goes_on(lexer, block, fence),
        None => yaml_goes_on(lexer, block),
    };
    if !goes_on {
        let outside = Block {
            begun: true,
            fence: None,
            ..block
        };
        outside.keep(lexer);
    }
    goes_on
}

/// Whether the fence `around` goes on in this line. Its marks of quotes and its
/// indentation are read then, and if this closes it, all of the line.
fn fence_goes_on(lexer: &mut Lexer<'_>, block: Block, around: Fence) -> bool {
    let marks = &lexer.text[..lexer.text.len().min(MARKS)];
    let (count, end) = quotes(marks, block.quotes);
    let (blanks, start) = indentation(&marks[end..], 0, usize::MAX);
    let at = end + blanks;
    let left = start < block.margin && !marks[at..].trim_ascii().is_empty();
    if count < block.quotes || left {
        return false;
    }
    read_quotes(lexer, end);
    let line = &lexer.text[at..];
    if lexer.place.short
        && start <= block.margin + 3
        && let Some((sign, length)) = fence(line)
        && sign == around.sign
        && length >= around.length
        && line[length..].trim_ascii().is_empty()
    {
        lexer.at = at + length;
        lexer.emit(at, Class::Punctuation);
        lexer.at = lexer.text.len();
        return false;
    }
    let (blanks, _) = indentation(&marks[end..], 0, block.margin + around.indent);
    lexer.at = end + blanks;
    true
}

/// Read all of a line that opens a fence at `at`, which is `indent` right of
/// the margin, and let its language in. False if none opens there.
fn fence_opens(lexer: &mut Lexer<'_>, at: usize, indent: usize, block: Block) -> bool {
    if !lexer.place.short {
        return false;
    }
    let Some((sign, length)) = fence(&lexer.text[at..]) else {
        return false;
    };
    let info = &lexer.text[at + length..];
    if sign == b'`' && info.contains(&sign) {
        // It is code in a line of text.
        return false;
    }
    lexer.at = at + length;
    lexer.emit(at, Class::Punctuation);
    let word = language_word(info);
    let from = lexer.at + word.start;
    lexer.at += word.end;
    lexer.emit(from, Class::Type);
    lexer.at = lexer.text.len();
    let fence = Some(Fence {
        sign,
        length,
        indent,
    });
    Block { fence, ..block }.keep(lexer);
    lexer.place.state.guests.let_in(named(&info[word]));
    true
}

/// The sign of the fence `text` starts with, and how many there are.
fn fence(text: &[u8]) -> Option<(u8, usize)> {
    let sign = *text.first()?;
    let length = text.iter().take_while(|byte| **byte == sign).count();
    (matches!(sign, b'`' | b'~') && length >= 3).then_some((sign, length))
}

/// The word after a fence that names its language, as in `js title=a`,
/// `rust,ignore` or `{.python}`.
pub(super) fn language_word(info: &[u8]) -> Range<usize> {
    let before = |byte: &u8| blank(*byte) || matches!(byte, b'{' | b'.');
    let after = |byte: &u8| blank(*byte) || matches!(byte, b',' | b':' | b'{' | b'}');
    let start = info.iter().take_while(|b| before(b)).count();
    let length = info[start..].iter().take_while(|b| !after(b)).count();
    start..start + length
}

/// How many quote marks a line starts with, up to `most`, and where the text
/// after them starts.
fn quotes(marks: &[u8], most: usize) -> (usize, usize) {
    let (mut count, mut end) = (0, 0);
    while count < most {
        let at = end + indentation(&marks[end..], 0, usize::MAX).0;
        if marks.get(at) != Some(&b'>') {
            break;
        }
        // The blank after it is part of the mark.
        let blank = matches!(marks.get(at + 1), Some(b' ' | b'\t'));
        end = at + 1 + usize::from(blank);
        count += 1;
    }
    (count, end)
}

/// Read the quote marks up to `end`.
fn read_quotes(lexer: &mut Lexer<'_>, end: usize) {
    while let Some(blanks) = memchr::memchr(b'>', &lexer.text[lexer.at..end]) {
        let at = lexer.at + blanks;
        lexer.at = at + 1;
        lexer.emit(at, Class::Punctuation);
    }
    lexer.at = end;
}

/// How many blanks `text`, which stands in `column`, starts with, and the
/// column after them. Those from the column `most` on are left out.
fn indentation(text: &[u8], mut column: usize, most: usize) -> (usize, usize) {
    let mut blanks = 0;
    while column < most {
        match text.get(blanks) {
            Some(b' ') => column += 1,
            Some(b'\t') => column = (column / 4 + 1) * 4,
            _ => break,
        }
        blanks += 1;
    }
    (blanks, column)
}

/// Whether an item of a list starts with a box to tick.
fn is_task(text: &[u8]) -> bool {
    let is_box = matches!(text, [b'[', b' ' | b'x' | b'X', b']', ..]);
    is_box && text.get(3).is_none_or(|next| blank(*next))
}

/// How long the mark of a list item here is.
fn list_mark(text: &[u8]) -> Option<usize> {
    let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
    let sign = text.get(digits)?;
    let is_mark = match digits {
        0 => matches!(sign, b'-' | b'*' | b'+'),
        1..=9 => matches!(sign, b'.' | b')'),
        _ => false,
    };
    let alone = text.get(digits + 1).is_none_or(|next| blank(*next));
    (is_mark && alone).then_some(digits + 1)
}
