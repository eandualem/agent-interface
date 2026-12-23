//! JSON, also with comments.

use super::{PLAIN, Rules};
use crate::colour::{scanner::Lexer, state::Mode};

pub(super) static RULES: Rules = Rules {
    endings: &["json", "jsonc", "json5", "ipynb", "webmanifest"],
    line_comment: Some(b"//"),
    block_comment: Some((b"/*", b"*/")),
    keywords: &[b"false", b"null", b"true"],
    token,
    key,
    ..PLAIN
};

fn token(lexer: &mut Lexer<'_>, byte: u8) -> bool {
    match byte {
        b'"' | b'\'' => lexer.open(Mode::Quote, 0, byte.into(), 1),
        b'-' if lexer.peek(1).is_ascii_digit() => lexer.number(),
        _ => return false,
    }
    true
}

fn key(lexer: &Lexer<'_>) -> bool {
    match lexer.next_after(lexer.at) {
        0 => lexer.below.trim_ascii_start().starts_with(b":"),
        next => next == b':',
    }
}
