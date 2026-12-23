//! YAML. How far right a line stands tells what holds it, so a string or a
//! block of text ends at the latest where a line stands too far left for it.

use super::{PLAIN, Rules};
use crate::colour::{
    Class,
    scanner::{Lexer, blank, starts_word},
    state::{LITERAL, MULTILINE, Mode, State},
};

pub(super) static RULES: Rules = Rules {
    endings: &["yaml", "yml"],
    line_comment: Some(b"#"),
    brackets: (b"[{", b"]}"),
    line_starts,
    line_ends,
    token,
    mode: block,
    key: |lexer| lexer.next_after(lexer.at) == b':',
    ..PLAIN
};

/// What the place in a line remembers. First, what can come next: a key or a
/// value, only a value, more of a long one, or nothing but signs.
const NEXT: usize = 0;
const ANY: u32 = 0;
const VALUE: u32 = 1;
const LONG: u32 = 2;
const SIGN: u32 = 3;
/// The column of the last key.
const KEY: usize = 1;
/// The least column of what belongs to the last key or list mark, 0 before
/// the first.
const LEAST: usize = 2;
/// The same for the block of text that starts on the next line, 0 for none.
const BLOCK: usize = 3;

/// A string or a block of text ends before a line that stands left of it, and
/// a list or map in brackets before a key at the very left.
fn line_starts(lexer: &mut Lexer<'_>) {
    let (state, indent) = (lexer.place.state, lexer.place.indent);
    let first = lexer.text.get(indent).copied().unwrap_or(b'\r');
    if first == b'\r' {
        return;
    }
    let ends = match state.mode() {
        Mode::Heredoc => indent < state.argument() as usize,
        Mode::Quote => indent < (state.argument() >> 8) as usize,
        _ => {
            let line = lexer.ahead();
            let left_open = state.brackets() > 0 && indent == 0 && starts_word(first);
            left_open && line.get(scalar(line, false, true)) == Some(&b':')
        }
    };
    if ends {
        lexer.place.state = State::start(state.guests);
    }
}

fn line_ends(lexer: &mut Lexer<'_>) {
    let least = lexer.place.notes[BLOCK];
    if least > 0 && lexer.place.state.mode() == Mode::Code {
        lexer.place.state = lexer.place.state.with(Mode::Heredoc, 0, least);
    }
}

/// Go on in a block of text.
fn block(lexer: &mut Lexer<'_>, from: usize) {
    lexer.stop();
    lexer.emit(from, Class::String);
}

fn token(lexer: &mut Lexer<'_>, byte: u8) -> bool {
    let at = lexer.at;
    let before = lexer.behind(at);
    let next = lexer.place.notes[NEXT];
    if byte == b'#' && (before == 0 || blank(before)) {
        // A comment.
        return false;
    }
    let in_brackets = lexer.place.state.brackets() > 0;
    let alone = lexer.text.get(at + 1).is_none_or(|next| blank(*next));
    let column = (lexer.place.read + at) as u32;
    match byte {
        _ if next == LONG => plain(lexer, in_brackets),
        b'-' | b'.' if before == 0 && is_document_mark(lexer.text) => {
            lexer.place.state = State::start(lexer.place.state.guests);
            lexer.at = 3;
            lexer.emit(at, Class::Punctuation);
        }
        b'-' | b'?' if alone && next == ANY && !in_brackets => {
            lexer.punctuation(byte);
            lexer.place.notes[LEAST] = column + 1;
        }
        b':' if alone || (in_brackets && next == SIGN) => {
            lexer.punctuation(byte);
            lexer.place.notes[NEXT] = VALUE;
            lexer.place.notes[LEAST] = lexer.place.notes[KEY] + 1;
        }
        b'[' | b'{' if next != SIGN => {
            let around = lexer.place.state;
            lexer.punctuation(byte);
            if !in_brackets {
                lexer.place.state = around.enter(1).unwrap_or(around);
            }
            lexer.place.notes[NEXT] = ANY;
        }
        b',' | b']' | b'}' if in_brackets => {
            lexer.punctuation(byte);
            lexer.place.notes[NEXT] = if byte == b',' { ANY } else { SIGN };
        }
        // Two in a row stand for one in the string.
        b'"' | b'\'' if next != SIGN || before == byte => string(lexer, byte, in_brackets),
        b'|' | b'>' if !in_brackets && next != SIGN && opens_block(lexer) => {}
        b'&' | b'!' | b'*' if next != SIGN => {
            let ends = |byte: u8| blank(byte) || (in_brackets && ends_in_brackets(byte));
            lexer.at = lexer.run(at, |byte| !ends(byte));
            lexer.emit(at, Class::Type);
            if byte == b'*' {
                lexer.place.notes[NEXT] = SIGN;
            }
        }
        _ if next == SIGN => lexer.at = lexer.run(at + 1, |byte| byte & 0xc0 == 0x80),
        _ => plain(lexer, in_brackets),
    }
    true
}

fn is_document_mark(line: &[u8]) -> bool {
    (line.starts_with(b"---") || line.starts_with(b"..."))
        && line.get(3).is_none_or(|next| blank(*next))
}

/// Read a string. It can go on below in lines that belong to its key or list
/// mark, or in which it began.
fn string(lexer: &mut Lexer<'_>, quote: u8, in_brackets: bool) {
    let column = (lexer.place.read + lexer.at) as u32;
    let notes = &mut lexer.place.notes;
    if notes[NEXT] == ANY {
        notes[KEY] = column;
    }
    notes[NEXT] = SIGN;
    let least = match notes[LEAST] {
        0 => lexer.place.indent as u32,
        least => least,
    };
    let goes_on = least > 0 && !in_brackets;
    let multiline = if goes_on { MULTILINE } else { 0 };
    let literal = if quote == b'\'' { LITERAL } else { 0 };
    let argument = u32::from(quote) | least.min(0xffff) << 8;
    lexer.open(Mode::Quote, multiline | literal, argument, 1);
}

/// Read the sign that starts a block of text below, if this is one: nothing
/// but its modifiers and a comment follows it.
fn opens_block(lexer: &mut Lexer<'_>) -> bool {
    let least = lexer.place.notes[LEAST];
    let (from, rest) = (lexer.at, lexer.ahead());
    let modifiers = |byte: &&u8| byte.is_ascii_digit() || matches!(byte, b'+' | b'-');
    let length = 1 + rest[1..].iter().take_while(modifiers).count();
    let after = rest[length..].trim_ascii_start();
    let alone = after.is_empty() || (after[0] == b'#' && blank(rest[length]));
    if least == 0 || !alone {
        return false;
    }
    lexer.at += length;
    lexer.emit(from, Class::Punctuation);
    lexer.place.notes[NEXT] = SIGN;
    lexer.place.notes[BLOCK] = least;
    true
}

/// Read a key or a value without quotes.
fn plain(lexer: &mut Lexer<'_>, in_brackets: bool) {
    let from = lexer.at;
    let next = lexer.place.notes[NEXT];
    if next == LONG {
        let rest = lexer.rest();
        let length = scalar(rest, in_brackets, false);
        lexer.at = from + length;
        if length < rest.len() {
            lexer.place.notes[NEXT] = SIGN;
        } else {
            lexer.stop();
        }
        return lexer.emit(from, Class::String);
    }
    let ahead = lexer.ahead();
    let can_be_key = in_brackets || next == ANY;
    let length = scalar(ahead, in_brackets, can_be_key);
    if length == ahead.len() && from + length < lexer.text.len() {
        lexer.place.notes[NEXT] = LONG;
        return;
    }
    if next == ANY {
        lexer.place.notes[KEY] = (lexer.place.read + from) as u32;
    }
    lexer.place.notes[NEXT] = SIGN;
    let text = ahead[..length].trim_ascii_end();
    lexer.at = from + text.len();
    let is_key = can_be_key && ahead.get(length) == Some(&b':');
    lexer.emit(from, if is_key { Class::Keyword } else { class(text) });
}

/// The end of the key or value without quotes that `text` starts with. Only a
/// key ends at a colon.
fn scalar(text: &[u8], in_brackets: bool, can_be_key: bool) -> usize {
    let ends_key = |next: &u8| blank(*next) || (in_brackets && ends_in_brackets(*next));
    let ends = |at: &usize| match text[*at] {
        b'#' => *at > 0 && blank(text[*at - 1]),
        b':' if can_be_key => text.get(*at + 1).is_none_or(ends_key),
        byte => in_brackets && ends_in_brackets(byte),
    };
    (0..text.len()).find(ends).unwrap_or(text.len())
}

fn ends_in_brackets(byte: u8) -> bool {
    matches!(byte, b',' | b'[' | b']' | b'{' | b'}')
}

/// What a value without quotes is.
fn class(value: &[u8]) -> Class {
    let word = value.to_ascii_lowercase();
    if matches!(word.as_slice(), b"true" | b"false" | b"null" | b"~") {
        return Class::Keyword;
    }
    // Dates and times too.
    let number = word.strip_prefix(b"-").unwrap_or(&word);
    let in_number = |byte: &u8| byte.is_ascii_digit() || b"._:+-etz".contains(byte);
    let digits = match number.strip_prefix(b"0x") {
        Some(hex) => hex.iter().all(u8::is_ascii_hexdigit),
        None => number.iter().all(in_number),
    };
    if digits && number.first().is_some_and(u8::is_ascii_digit) {
        Class::Number
    } else {
        Class::String
    }
}
