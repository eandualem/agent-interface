//! What stands out in a line of text: stressed words, code, links and
//! addresses. All of it starts and ends in one line. Whether something starts
//! at a mark is told by what follows the mark, up to [`AHEAD`], so a line in
//! pieces comes out as the whole.

use std::ops::Range;

use super::{HEADING, TABLE};
use crate::colour::{
    AHEAD, Class,
    scanner::{Lexer, blank, in_word},
};

/// What the place in a line remembers: the column where each of these ends.
const STRONG: usize = 0;
const EMPHASIS: usize = 1;
const STRUCK: usize = 2;
const LINK: usize = 3;

/// Go on in the text of a line.
pub(super) fn text(lexer: &mut Lexer<'_>, _: usize) {
    // Where the text begins that has no colour yet.
    let mut from = lexer.at;
    let mut closers = Closers::default();
    while let Some(found) = lexer.rest().iter().position(|byte| can_be_mark(*byte)) {
        lexer.at += found;
        if let Some(end) = mark(lexer, from, &mut closers) {
            from = end;
        }
    }
    lexer.stop();
    plain(lexer, from);
}

/// Whether [`mark`] has to look at a byte.
fn can_be_mark(byte: u8) -> bool {
    matches!(
        byte,
        b'\\' | b'`' | b'*' | b'_' | b'~' | b'[' | b']' | b'!' | b'<' | b'|' | b'h'
    )
}

/// Read what may be a mark, and before it give the text since `from` its
/// colour. Returns where the next text begins, or `None` if this is only text.
fn mark(lexer: &mut Lexer<'_>, from: usize, closers: &mut Closers) -> Option<usize> {
    let (at, text) = (lexer.at, lexer.text);
    let after = lexer.peek(1);
    // As text it is one byte, unless said otherwise.
    lexer.at += 1;
    match text[at] {
        b'\\' => {
            lexer.at += usize::from(after.is_ascii_punctuation());
            None
        }
        b'`' => {
            lexer.at = lexer.run(at, |byte| byte == b'`');
            let end = code(text, at)?;
            Some(token(lexer, from, at..end, Class::Literal))
        }
        b'*' | b'_' | b'~' => signs(lexer, from, at, closers),
        b'[' => {
            if is_on(lexer, at, LINK) || closers.none(text, b']', at + 1) {
                return None;
            }
            let (close, _) = link(text, at)?;
            let end = token(lexer, from, at..at + 1, Class::Punctuation);
            lexer.place.notes[LINK] = column(lexer, close) as u32;
            Some(end)
        }
        b']' => {
            if !ends_here(lexer, at, LINK) {
                return None;
            }
            let end = target(text, at + 1)?;
            Some(read_target(lexer, from, at, end))
        }
        b'!' => {
            if after != b'[' || closers.none(text, b']', at + 2) {
                return None;
            }
            let (close, end) = link(text, at + 1)?;
            let alternative = token(lexer, from, at..at + 2, Class::Punctuation);
            token(lexer, alternative, alternative..close, Class::Link);
            Some(read_target(lexer, close, close, end))
        }
        b'<' => {
            let (end, class) = in_angles(text, at)?;
            Some(token(lexer, from, at..end, class))
        }
        b'|' => (lexer.place.state.argument() & TABLE != 0)
            .then(|| token(lexer, from, at..at + 1, Class::Punctuation)),
        // The start of `http`.
        _ => {
            if in_word(lexer.behind(at)) || is_on(lexer, at, LINK) {
                return None;
            }
            let end = address(text, at)?;
            Some(token(lexer, from, at..end, Class::String))
        }
    }
}

/// Give the text since `from` its colour, and then `range`, which ends it.
/// Returns the end of the range.
fn token(lexer: &mut Lexer<'_>, from: usize, range: Range<usize>, class: Class) -> usize {
    lexer.at = range.start;
    plain(lexer, from);
    lexer.at = range.end;
    lexer.emit(range.start, class);
    range.end
}

/// Give the text since `from` the colour of what it stands in.
fn plain(lexer: &mut Lexer<'_>, from: usize) {
    let class = if is_on(lexer, from, STRUCK) {
        Class::Comment
    } else if lexer.place.state.argument() & HEADING != 0 {
        Class::Heading
    } else if is_on(lexer, from, LINK) {
        Class::Link
    } else {
        match (is_on(lexer, from, STRONG), is_on(lexer, from, EMPHASIS)) {
            (true, true) => Class::StrongEmphasis,
            (true, false) => Class::Strong,
            (false, true) => Class::Emphasis,
            (false, false) => return,
        }
    };
    lexer.emit(from, class);
}

/// How far into its line a byte of this piece is.
fn column(lexer: &Lexer<'_>, at: usize) -> usize {
    lexer.place.read + at
}

/// Whether the text at a byte is inside of `what`.
fn is_on(lexer: &Lexer<'_>, at: usize, what: usize) -> bool {
    column(lexer, at) < lexer.place.notes[what] as usize
}

/// Whether `what` ends at a byte. Nothing ends at the start of a line.
fn ends_here(lexer: &Lexer<'_>, at: usize, what: usize) -> bool {
    let column = column(lexer, at);
    column > 0 && column == lexer.place.notes[what] as usize
}

/// What is looked at of a text to tell what starts at `at`.
fn seen(text: &[u8], at: usize) -> &[u8] {
    &text[..text.len().min(at + AHEAD)]
}

/// Where each sign can next close something, so that of many that close
/// nothing not every one looks through the same text again.
#[derive(Default)]
struct Closers([usize; 4]);

impl Closers {
    /// Whether `sign` closes nothing in what is seen from `from` on.
    fn none(&mut self, text: &[u8], sign: u8, from: usize) -> bool {
        let text = seen(text, from);
        let next = match sign {
            b'*' => &mut self.0[0],
            b'_' => &mut self.0[1],
            b'~' => &mut self.0[2],
            _ => &mut self.0[3],
        };
        *next = from.max(*next);
        while let Some(byte) = text.get(*next) {
            if *byte == sign && (sign == b']' || !blank(text[*next - 1])) {
                return false;
            }
            *next += 1;
        }
        true
    }
}

/// The same sign once or more, as in `**`.
struct Signs {
    length: usize,
    opens: bool,
    closes: bool,
}

impl Signs {
    /// Those at `at`, after the byte `before`, by the rules of CommonMark.
    fn of(text: &[u8], at: usize, before: u8) -> Self {
        let sign = text[at];
        let length = count(&text[at..], sign);
        let after = text.get(at + length).copied().unwrap_or(0);
        let gap = |byte: u8| byte == 0 || blank(byte);
        let before_mark = before.is_ascii_punctuation();
        let after_mark = after.is_ascii_punctuation();
        let left = !gap(after) && (!after_mark || before_mark || gap(before));
        let right = !gap(before) && (!before_mark || after_mark || gap(after));
        // In a word, `_` is a part of it.
        let any = sign != b'_';
        Self {
            length,
            opens: left && (any || !right || before_mark),
            closes: right && (any || !left || after_mark),
        }
    }

    /// Whether `length` of these can be a mark. Three are both `**` and `*`.
    fn have(&self, length: usize) -> bool {
        self.length == length || self.length == 3
    }
}

fn count(text: &[u8], sign: u8) -> usize {
    text.iter().take_while(|byte| **byte == sign).count()
}

/// Read the signs at `at`: they close what ends there, or open what ends
/// further on.
fn signs(lexer: &mut Lexer<'_>, from: usize, at: usize, closers: &mut Closers) -> Option<usize> {
    let text = lexer.text;
    let sign = text[at];
    let signs = Signs::of(text, at, lexer.behind(at));
    let start = at + signs.length;
    let marks: &[(usize, usize)] = if sign == b'~' {
        &[(STRUCK, 2)]
    } else {
        &[(STRONG, 2), (EMPHASIS, 1)]
    };
    let ended = marks.iter().filter(|(what, _)| ends_here(lexer, at, *what));
    let closed: usize = ended.map(|(_, length)| length).sum();
    if closed > 0 {
        let end = start.min(at + closed);
        return Some(token(lexer, from, at..end, Class::Punctuation));
    }
    lexer.at = start;
    if !signs.opens || signs.length > 3 || closers.none(text, sign, start) {
        return None;
    }
    let mut notes = lexer.place.notes;
    let mut used = 0;
    for (what, length) in marks {
        if signs.have(*length)
            && !is_on(lexer, at, *what)
            && let Some(end) = closing(text, start, sign, *length)
        {
            notes[*what] = column(lexer, end) as u32;
            used += length;
        }
    }
    if used == 0 {
        return None;
    }
    let end = token(lexer, from, start - used..start, Class::Punctuation);
    lexer.place.notes = notes;
    Some(end)
}

/// Where the signs are that close what `length` of them open before `from`.
/// Others that open the same in between are closed first.
fn closing(text: &[u8], from: usize, sign: u8, length: usize) -> Option<usize> {
    let text = seen(text, from);
    let (mut at, mut depth) = (from, 0);
    while let Some(byte) = text.get(at) {
        if let Some(end) = without_marks(text, at) {
            at = end;
        } else if *byte == sign {
            let signs = Signs::of(text, at, text[at - 1]);
            if signs.have(length) && signs.closes {
                if depth == 0 {
                    return Some(at);
                }
                depth -= 1;
            } else if signs.have(length) && signs.opens {
                depth += 1;
            }
            at += signs.length;
        } else {
            at += 1;
        }
    }
    None
}

/// The end of the escape or the code at `at`. No mark counts in it.
fn without_marks(text: &[u8], at: usize) -> Option<usize> {
    match text[at] {
        b'\\' => Some(at + 2),
        b'`' => Some(code(text, at).unwrap_or(at + count(&text[at..], b'`'))),
        _ => None,
    }
}

/// The end of the code that starts with the backticks at `at`, and ends with
/// as many.
fn code(text: &[u8], at: usize) -> Option<usize> {
    let text = seen(text, at);
    let length = count(&text[at..], b'`');
    let mut from = at + length;
    while let Some(found) = memchr::memchr(b'`', &text[from..]) {
        let start = from + found;
        let closes = count(&text[start..], b'`');
        from = start + closes;
        if closes == length {
            return Some(from);
        }
    }
    None
}

/// For the bracket at `at` that starts a link: where its text ends, and where
/// what says where it goes does.
fn link(text: &[u8], at: usize) -> Option<(usize, usize)> {
    let text = seen(text, at);
    let close = closing_bracket(text, at + 1)?;
    Some((close, target(text, close + 1)?))
}

/// The bracket that closes the one before `at`.
pub(super) fn closing_bracket(text: &[u8], mut at: usize) -> Option<usize> {
    let text = seen(text, at);
    let mut depth = 0;
    while let Some(byte) = text.get(at) {
        if let Some(end) = without_marks(text, at) {
            at = end;
            continue;
        }
        match byte {
            b'[' => depth += 1,
            b']' if depth == 0 => return Some(at),
            b']' => depth -= 1,
            _ => {}
        }
        at += 1;
    }
    None
}

/// The end of the brackets at `at` that say where a link goes.
fn target(text: &[u8], at: usize) -> Option<usize> {
    match text.get(at)? {
        b'(' => {
            let end = destination(text, at + 1);
            (text.get(end) == Some(&b')')).then_some(end + 1)
        }
        b'[' => closing_bracket(text, at + 1).map(|close| close + 1),
        _ => None,
    }
}

/// Read from the bracket at `close`, which ends the text of a link since
/// `from`, to the `end` of where it goes.
fn read_target(lexer: &mut Lexer<'_>, from: usize, close: usize, end: usize) -> usize {
    let start = token(lexer, from, close..close + 2, Class::Punctuation);
    lexer.at = end - 1;
    lexer.emit(start, Class::String);
    lexer.at = end;
    lexer.emit(end - 1, Class::Punctuation);
    end
}

/// Past the address at `at`, the title it may have, and blanks.
pub(super) fn destination(text: &[u8], at: usize) -> usize {
    let past_blanks = |at: usize| at + text[at..].iter().take_while(|b| blank(**b)).count();
    let mut end = past_blanks(at);
    if text.get(end) == Some(&b'<') {
        end += memchr::memchr(b'>', &text[end..]).map_or(0, |close| close + 1);
    } else {
        let mut depth = 0;
        while let Some(byte) = text.get(end) {
            match byte {
                b'(' => depth += 1,
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                _ if blank(*byte) => break,
                _ => {}
            }
            end += 1;
        }
    }
    let title = past_blanks(end);
    let quote = match text.get(title) {
        Some(b'(') => b')',
        Some(quote @ (b'"' | b'\'')) => *quote,
        _ => return title,
    };
    let closes = |at: &usize| text[*at] == quote && text[*at - 1] != b'\\';
    let close = (title + 1..text.len()).find(closes);
    close.map_or(title, |close| past_blanks(close + 1))
}

/// The end of the comment or the address in angle brackets at `at`.
fn in_angles(text: &[u8], at: usize) -> Option<(usize, Class)> {
    let rest = &seen(text, at)[at..];
    if rest.starts_with(b"<!--") {
        let end = memchr::memmem::find(&rest[4..], b"-->")?;
        return Some((at + 4 + end + 3, Class::Comment));
    }
    let ends = |byte: &u8| blank(*byte) || matches!(byte, b'<' | b'>');
    let end = 1 + rest[1..].iter().position(ends)?;
    let inside = &rest[1..end];
    let scheme = inside
        .iter()
        .position(|byte| !byte.is_ascii_alphanumeric())?;
    // `<https://…>` or `<name@…>`.
    let is_address = rest[end] == b'>'
        && ((scheme > 1 && inside[scheme] == b':') || (scheme > 0 && inside.contains(&b'@')));
    is_address.then_some((at + end + 1, Class::String))
}

/// The end of the address that stands bare in the text at `at`.
fn address(text: &[u8], at: usize) -> Option<usize> {
    let rest = &seen(text, at)[at..];
    let schemes: [&[u8]; 2] = [b"https://", b"http://"];
    let scheme = schemes.iter().find(|scheme| rest.starts_with(scheme))?;
    let start = scheme.len();
    let mut depth = 0;
    let mut end = start;
    while let Some(byte) = rest.get(end) {
        match byte {
            b'(' => depth += 1,
            b')' if depth == 0 => break,
            b')' => depth -= 1,
            b'<' | b'>' | b'"' | b'`' | b'|' | b'[' | b']' => break,
            _ if blank(*byte) => break,
            _ => {}
        }
        end += 1;
    }
    // Not the end of the sentence, nor half a character.
    let whole = |end: usize| text.get(at + end).is_none_or(|byte| byte & 0xc0 != 0x80);
    while end > start && (b".,:;!?*_~'".contains(&rest[end - 1]) || !whole(end)) {
        end -= 1;
    }
    (end > start).then_some(at + end)
}
