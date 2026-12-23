//! The elements a script can hold: tags, and the text between them. A tag is
//! left where code starts in it, and gone on with after that code.

use crate::colour::{
    Before, Class,
    scanner::{Lexer, blank, in_word, matching, starts_word},
    state::{DEEPEST, LITERAL, MULTILINE, Mode, State},
};

/// The tag that ends an element.
const CLOSING: u32 = 1 << 5;

/// An element that was never closed ends at the next statement.
pub(super) fn line_starts(lexer: &mut Lexer<'_>) {
    if lexer.place.state.in_element() && statement(lexer.text) {
        lexer.place.state = State::start(lexer.place.state.guests);
    }
}

/// Whether a line without indentation starts a statement of a script. The text
/// of an element is indented.
fn statement(line: &[u8]) -> bool {
    let word = line.split(|byte| *byte == b' ').next().unwrap_or_default();
    word.len() < line.len()
        && matches!(
            word,
            b"async"
                | b"class"
                | b"const"
                | b"export"
                | b"function"
                | b"import"
                | b"interface"
                | b"let"
                | b"type"
                | b"var"
        )
}

pub(super) fn token(lexer: &mut Lexer<'_>, byte: u8) -> bool {
    let starts = byte == b'<' && element_starts(lexer);
    if starts {
        tag_starts(lexer, 0);
    }
    starts
}

pub(super) fn mode(lexer: &mut Lexer<'_>, _: usize) {
    if lexer.place.state.mode() == Mode::Tag {
        tag(lexer);
    } else {
        between_tags(lexer);
    }
}

/// Whether a byte belongs to a name in a tag, as in `aria-label` or `Menu.Item`.
fn in_tag_name(byte: u8) -> bool {
    in_word(byte) || matches!(byte, b'-' | b'.' | b':')
}

/// Whether an element starts at the `<` here, and not a comparison or the
/// parameters of a type.
fn element_starts(lexer: &Lexer<'_>) -> bool {
    let ahead = lexer.ahead();
    let first = lexer.peek(1);
    if matches!(lexer.place.before, Before::Value | Before::Dot)
        || !(first == b'>' || starts_word(first))
    {
        return false;
    }
    let name = ahead[1..].iter().take_while(|b| in_tag_name(**b)).count();
    let rest = &ahead[1 + name..];
    let generic = rest.starts_with(b">(") && memchr::memmem::find(rest, b"</").is_none();
    let after = rest.trim_ascii_start();
    // `<const T,>(…)` too.
    let constant = &ahead[1..1 + name] == b"const";
    !(generic || constant || after.starts_with(b"extends "))
        && !matches!(after.first(), Some(b',' | b'='))
}

/// Go on in the text of an element, to the next tag or code in it.
fn between_tags(lexer: &mut Lexer<'_>) {
    while let Some(found) = memchr::memchr2(b'<', b'{', lexer.rest()) {
        lexer.at += found;
        let next = lexer.peek(1);
        if lexer.peek(0) == b'{' {
            if lexer.enter(1) {
                return;
            }
        } else if starts_word(next) || matches!(next, b'/' | b'>') {
            let depth = lexer.place.state.argument();
            return tag_starts(lexer, depth);
        }
        lexer.at += 1;
    }
    lexer.stop();
}

/// The start of a tag, up to its attributes, inside `depth` elements.
fn tag_starts(lexer: &mut Lexer<'_>, depth: u32) {
    let from = lexer.at;
    let closing = lexer.peek(1) == b'/';
    lexer.at += 1 + usize::from(closing);
    lexer.emit(from, Class::Punctuation);
    let argument = depth | if closing { CLOSING } else { 0 };
    lexer.place.state = lexer.place.state.with(Mode::Tag, 0, argument);
    lexer.place.fresh = false;
    lexer.place.defining = None;
    let name = lexer.at;
    lexer.at = lexer.run(name, in_tag_name);
    if lexer
        .since(name)
        .first()
        .is_some_and(u8::is_ascii_uppercase)
    {
        lexer.emit(name, Class::Type);
    }
    if lexer.peek(0) != b'<' {
        return;
    }
    let types = matching(lexer.ahead(), b'<', b'>').map_or(lexer.at, |end| lexer.at + end);
    while lexer.at < types {
        let from = lexer.at;
        if starts_word(lexer.peek(0)) {
            lexer.word();
        } else {
            lexer.at += 1;
            if !blank(lexer.text[from]) {
                lexer.emit(from, Class::Punctuation);
            }
        }
    }
}

/// Go on in a tag, to its end or to a string, comment or code in it.
fn tag(lexer: &mut Lexer<'_>) {
    let argument = lexer.place.state.argument();
    let depth = argument & DEEPEST;
    while lexer.at < lexer.end {
        let from = lexer.at;
        let byte = lexer.peek(0);
        let next = lexer.peek(1);
        if blank(byte) {
            lexer.at += 1;
            continue;
        }
        if starts_word(byte) {
            lexer.at = lexer.run(from, in_tag_name);
            continue;
        }
        if byte == b'{' && lexer.enter(1) {
            return;
        }
        let remark = byte == b'/' && matches!(next, b'/' | b'*');
        if (remark || matches!(byte, b'"' | b'\''))
            && let Some(state) = lexer.place.state.enter(0)
        {
            lexer.place.state = state;
            if !(remark && lexer.comment_starts()) {
                lexer.open(Mode::Quote, MULTILINE | LITERAL, byte.into(), 1);
            }
            return;
        }
        let empty = byte == b'/' && next == b'>';
        lexer.at += if empty { 2 } else { 1 };
        lexer.emit(from, Class::Punctuation);
        if empty {
            return tag_ended(lexer, depth);
        } else if byte == b'>' && argument & CLOSING != 0 {
            return tag_ended(lexer, depth.saturating_sub(1));
        } else if byte == b'>' {
            return tag_ended(lexer, depth + 1);
        }
    }
}

/// Into the text of `depth` elements, or back to the code around them.
fn tag_ended(lexer: &mut Lexer<'_>, depth: u32) {
    let mode = if depth == 0 { Mode::Code } else { Mode::Text };
    lexer.place.state = lexer.place.state.with(mode, 0, depth.min(DEEPEST));
}
