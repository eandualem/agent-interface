//! TOML. A list stands in a frame, so that a list in it is told from the
//! heading of a table.

use std::ops::Range;

use super::{PLAIN, Rules};
use crate::colour::{
    Class, Kind,
    scanner::{Lexer, blank, in_word},
    state::{LITERAL, Mode, State},
};

pub(super) static RULES: Rules = Rules {
    endings: &["toml"],
    files: &["Cargo.lock", "poetry.lock", "uv.lock"],
    line_comment: Some(b"#"),
    brackets: (b"[", b"]"),
    keywords: &[b"false", b"true"],
    token,
    key: |lexer| lexer.next_after(lexer.at) == b'=',
    ..PLAIN
};

fn token(lexer: &mut Lexer<'_>, byte: u8) -> bool {
    match byte {
        b'"' | b'\'' => {
            let flags = if byte == b'"' { 0 } else { LITERAL };
            if lexer.peek(1) == byte && lexer.peek(2) == byte {
                lexer.open(Mode::Triple, flags, byte.into(), 3);
            } else {
                lexer.open(Mode::Quote, flags, byte.into(), 1);
            }
        }
        b'[' => {
            if !heading(lexer) {
                let around = lexer.place.state;
                lexer.punctuation(byte);
                if around.brackets() == 0 {
                    lexer.place.state = around.enter(1).unwrap_or(around);
                }
            }
        }
        _ if in_word(byte) || matches!(byte, b'-' | b'+') => {
            let from = lexer.at;
            lexer.at = lexer.run(from, |byte| {
                in_word(byte) || matches!(byte, b'-' | b'.' | b'+' | b':')
            });
            if (RULES.key)(lexer) || RULES.keywords.binary_search(&lexer.since(from)).is_ok() {
                lexer.emit(from, Class::Keyword);
            } else if byte.is_ascii_digit() || matches!(byte, b'-' | b'+') {
                lexer.emit(from, Class::Number);
            }
            lexer.place.fresh = false;
        }
        _ => return false,
    }
    true
}

/// Read the heading of a table, if one is here. Inside a list, only what
/// stands at the left is one: the list was never closed.
fn heading(lexer: &mut Lexer<'_>) -> bool {
    let can_be = lexer.place.state.brackets() == 0 || lexer.place.indent == 0;
    if !(lexer.place.fresh && can_be) {
        return false;
    }
    let Some(name) = table(lexer.ahead()) else {
        return false;
    };
    let from = lexer.at;
    let double = usize::from(lexer.peek(1) == b'[');
    lexer.place.fresh = false;
    lexer.place.state = State::start(lexer.place.state.guests);
    let name = from + name.start..from + name.end;
    lexer.at = name.end + 1 + double;
    lexer.define(name, Kind::Section);
    lexer.emit(from, Class::Type);
    true
}

/// The name in a table's heading, unlike a list that starts a line.
fn table(rest: &[u8]) -> Option<Range<usize>> {
    let double = rest.starts_with(b"[[");
    let start = if double { 2 } else { 1 };
    let end = memchr::memchr(b']', rest)?;
    if double && rest.get(end + 1) != Some(&b']') {
        return None;
    }
    let after = rest[end..]
        .iter()
        .find(|byte| !blank(**byte) && **byte != b']');
    let name = rest.get(start..end)?;
    let heading = !name.trim_ascii().is_empty()
        && matches!(after, None | Some(b'#'))
        && memchr::memchr(b',', name).is_none();
    heading.then_some(start..end)
}
