//! Rust.

use std::ops::Range;

use super::{PLAIN, Rules};
use crate::colour::{
    Before, Class, Kind,
    scanner::{Lexer, blank, in_word, matching, starts_word},
    state::{MULTILINE, Mode},
};

pub(super) static RULES: Rules = Rules {
    endings: &["rs"],
    names: &["rust"],
    line_comment: Some(b"//"),
    block_comment: Some((b"/*", b"*/")),
    nested_comments: true,
    keywords: &[
        b"Self",
        b"as",
        b"async",
        b"await",
        b"break",
        b"const",
        b"continue",
        b"crate",
        b"dyn",
        b"else",
        b"enum",
        b"extern",
        b"false",
        b"fn",
        b"for",
        b"if",
        b"impl",
        b"in",
        b"let",
        b"loop",
        b"match",
        b"mod",
        b"move",
        b"mut",
        b"pub",
        b"ref",
        b"return",
        b"self",
        b"static",
        b"struct",
        b"super",
        b"trait",
        b"true",
        b"type",
        b"unsafe",
        b"use",
        b"where",
        b"while",
    ],
    contextual: &[b"union"],
    types: &[
        b"bool", b"char", b"f32", b"f64", b"i128", b"i16", b"i32", b"i64", b"i8", b"isize", b"str",
        b"u128", b"u16", b"u32", b"u64", b"u8", b"usize",
    ],
    defines: &[
        (b"const", Kind::Value),
        (b"enum", Kind::Type),
        (b"fn", Kind::Function),
        (b"mod", Kind::Module),
        (b"static", Kind::Value),
        (b"struct", Kind::Type),
        (b"trait", Kind::Type),
        (b"type", Kind::Type),
        (b"union", Kind::Type),
    ],
    // `const fn` defines a function, `static mut` still a value.
    between: &[b"mut"],
    modifiers: &[b"crate", b"pub", b"super", b"unsafe"],
    // `pub(crate) const` is still at its start.
    signs: b"()",
    // Neither `*const u8` nor `<const N: usize>` define a value.
    values_first: true,
    generic_call: Some(b"::<"),
    clauses: &[b"where"],
    token,
    word,
    defined,
    ..PLAIN
};

fn token(lexer: &mut Lexer<'_>, byte: u8) -> bool {
    match byte {
        b'"' => lexer.open(Mode::Quote, MULTILINE, b'"'.into(), 1),
        b'\'' => apostrophe(lexer, 0),
        b'b' if lexer.peek(1) == b'\'' => apostrophe(lexer, 1),
        b'b' | b'c' if lexer.peek(1) == b'"' => {
            lexer.open(Mode::Quote, MULTILINE, b'"'.into(), 2);
        }
        b'b' | b'c' | b'r' => {
            let r = usize::from(byte != b'r');
            if lexer.peek(r) != b'r' {
                return false;
            }
            let first = lexer.at + r + 1;
            let end = lexer.run(first, |byte| byte == b'#');
            if lexer.text.get(end) == Some(&b'"') {
                let hashes = end - first;
                lexer.open(Mode::Raw, 0, hashes as u32, r + 1 + hashes + 1);
            } else if byte == b'r' && hashes_name(&lexer.text[first..]) {
                let from = lexer.at;
                lexer.at = lexer.run(first + 1, in_word);
                lexer.named(from);
            } else {
                return false;
            }
        }
        b'#' if lexer.peek(1) == b'[' || (lexer.peek(1) == b'!' && lexer.peek(2) == b'[') => {
            attribute(lexer);
        }
        _ => return false,
    }
    true
}

/// An attribute, to its end or to the first string or comment in it.
fn attribute(lexer: &mut Lexer<'_>) {
    let from = lexer.at;
    lexer.at += if lexer.peek(1) == b'!' { 3 } else { 2 };
    let mut depth = 1;
    while depth > 0 && lexer.at < lexer.text.len() {
        match lexer.text[lexer.at] {
            b'"' | b'\'' | b'/' => break,
            b'[' => depth += 1,
            b']' => depth -= 1,
            _ => {}
        }
        lexer.at += 1;
    }
    if lexer.peek(0) == b'"' {
        // The string starts with what stands before its quote.
        while matches!(lexer.text[lexer.at - 1], b'#' | b'r' | b'b' | b'c') {
            lexer.at -= 1;
        }
    }
    lexer.emit(from, Class::Punctuation);
}

/// A character, or a lifetime. `prefix` bytes stand before the quote.
fn apostrophe(lexer: &mut Lexer<'_>, prefix: usize) {
    let from = lexer.at;
    lexer.at += prefix;
    let first = lexer.peek(1);
    let end = if first == b'\\' {
        memchr::memchr(b'\'', lexer.text.get(lexer.at + 3..).unwrap_or_default())
            .map(|found| lexer.at + 4 + found)
    } else {
        let length = match first {
            0xf0.. => 4,
            0xe0.. => 3,
            0xc0.. => 2,
            _ => 1,
        };
        (lexer.peek(1 + length) == b'\'').then_some(lexer.at + 2 + length)
    };
    let class = if let Some(end) = end {
        lexer.at = end;
        Class::String
    } else if starts_word(first) {
        lexer.at = lexer.run(lexer.at + 1, in_word);
        Class::Type
    } else {
        lexer.at += 1;
        Class::Punctuation
    };
    lexer.emit(from, class);
    lexer.place.before = Before::Value;
}

/// An `impl` block, and a macro where it is called or defined.
fn word(lexer: &mut Lexer<'_>, from: usize) -> bool {
    let word = lexer.since(from);
    if lexer.place.fresh && word == b"impl" {
        lexer.keyword(from);
        if let Some(range) = implementation(lexer.ahead()) {
            let range = lexer.at + range.start..lexer.at + range.end;
            lexer.define(range, Kind::Implementation);
        }
        return true;
    }
    if lexer.peek(0) != b'!' || lexer.peek(1) == b'=' || lexer.is_keyword(word) {
        return false;
    }
    lexer.at += 1;
    lexer.emit(from, Class::Function);
    lexer.place.before = Before::Operator;
    lexer.place.fresh = false;
    lexer.place.defining = (word == b"macro_rules").then_some(Kind::Function);
    true
}

fn defined(lexer: &Lexer<'_>, defining: Option<Kind>, _: Option<usize>, _: bool) -> Option<Kind> {
    // A parameter on a line of its own: `const N: usize,`.
    let parameter = defining == Some(Kind::Value) && lexer.ahead().trim_ascii_end().ends_with(b",");
    defining.filter(|_| !parameter)
}

/// Whether this is `#` and a word, as in the raw name `r#type`.
fn hashes_name(rest: &[u8]) -> bool {
    matches!(rest, [b'#', next, ..] if starts_word(*next))
}

/// What the rest of a line after `impl` is for: past its own generics, up to
/// its body or bounds.
fn implementation(rest: &[u8]) -> Option<Range<usize>> {
    let start = if rest.first() == Some(&b'<') {
        matching(rest, b'<', b'>')?
    } else {
        0
    };
    let body = memchr::memchr(b'{', rest).unwrap_or(rest.len());
    let bounds = memchr::memmem::find(rest, b" where").unwrap_or(rest.len());
    let named = rest.get(start..body.min(bounds))?;
    let start = start + named.iter().position(|byte| !blank(*byte))?;
    Some(start..start + rest[start..body.min(bounds)].trim_ascii_end().len())
}
