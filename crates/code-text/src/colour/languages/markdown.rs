//! Markdown: quotes, lists and fences. A fence names the language in it.

use std::ops::Range;

use super::{PLAIN, Rules, named, prose};
use crate::colour::{
    AHEAD, Class,
    scanner::{Lexer, blank},
};

pub(super) static RULES: Rules = Rules {
    endings: &["md", "markdown", "mdown", "mkd", "mdx"],
    guest_goes_on,
    line_starts,
    token: prose,
    ..PLAIN
};

/// How far into a line its quote and list marks are looked for. Even with one
/// Markdown in another, all of them are among what the view sees of a line.
const MARKS: usize = AHEAD / 4;

/// The most quote marks that are counted.
const QUOTES: usize = 15;

/// What is kept from line to line.
#[derive(Clone, Copy)]
struct Block {
    /// How many quote marks the line has.
    quotes: usize,
    /// The column where the text of the innermost list item starts, counted
    /// after the quote marks. 0 outside a list.
    margin: usize,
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
        let length = kept >> 12 & 0x3f;
        Self {
            quotes: kept & 0xf,
            margin: kept >> 4 & 0xff,
            fence: (length > 0).then_some(Fence {
                sign: if kept >> 18 & 1 == 0 { b'`' } else { b'~' },
                length,
                indent: kept >> 19 & 3,
            }),
        }
    }

    fn keep(self, lexer: &mut Lexer<'_>) {
        let mut kept = self.quotes | self.margin.min(0xff) << 4;
        if let Some(fence) = self.fence {
            let tilde = usize::from(fence.sign == b'~');
            kept |= fence.length.min(0x3f) << 12 | tilde << 18 | fence.indent << 19;
        }
        lexer.place.state.guests.keep(kept as u32);
    }
}

/// Read the marks a line starts with: of quotes, then of lists, then a fence.
fn line_starts(lexer: &mut Lexer<'_>) {
    let mut block = Block::of(lexer);
    let marks = &lexer.text[..lexer.text.len().min(MARKS)];
    let (count, end) = quotes(marks, QUOTES);
    read_quotes(lexer, end);
    if count != block.quotes {
        block.quotes = count;
        block.margin = 0;
    }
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
            block.margin = block.margin.min(if start < 2 { 0 } else { start });
        }
        if empty || start > block.margin + 3 {
            break;
        }
        if fence_opens(lexer, at, start - block.margin, block) {
            return;
        }
        let Some(length) = list_mark(&marks[at..]) else {
            break;
        };
        lexer.at = at + length;
        lexer.emit(at, Class::Number);
        column = start + length;
    }
    block.keep(lexer);
}

/// Whether the fence goes on in this line. If so, its marks of quotes and the
/// indentation of the fence are read, and if this closes it, all of it.
fn guest_goes_on(lexer: &mut Lexer<'_>) -> bool {
    let block = Block::of(lexer);
    // This only counts if the fence ends.
    let outside = Block {
        fence: None,
        ..block
    };
    outside.keep(lexer);
    let Some(around) = block.fence else {
        return false;
    };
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
fn language_word(info: &[u8]) -> Range<usize> {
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
