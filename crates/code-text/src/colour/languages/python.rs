//! Python. An f-string is a string with code in it, and holds its quote and
//! whether there are three of them.

use super::{Holes, PLAIN, Rules};
use crate::colour::{
    Kind,
    scanner::{Lexer, starts_word},
    state::{APOSTROPHE, Mode, TRIPLE},
};

pub(super) static RULES: Rules = Rules {
    endings: &["py", "pyi", "pyw"],
    programs: &["python*"],
    line_comment: Some(b"#"),
    holes: Some(Holes {
        quote: b'"',
        opener: b"{",
        multiline: false,
        // It says how to show what the code before it gives.
        format: Some(b':'),
    }),
    brackets: (b"([{", b")]}"),
    keywords: &[
        b"False",
        b"None",
        b"True",
        b"and",
        b"as",
        b"assert",
        b"async",
        b"await",
        b"break",
        b"class",
        b"continue",
        b"def",
        b"del",
        b"elif",
        b"else",
        b"except",
        b"finally",
        b"for",
        b"from",
        b"global",
        b"if",
        b"import",
        b"in",
        b"is",
        b"lambda",
        b"nonlocal",
        b"not",
        b"or",
        b"pass",
        b"raise",
        b"return",
        b"self",
        b"try",
        b"while",
        b"with",
        b"yield",
    ],
    contextual: &[b"case", b"match", b"type"],
    types: &[
        b"bool",
        b"bytearray",
        b"bytes",
        b"complex",
        b"dict",
        b"float",
        b"frozenset",
        b"int",
        b"list",
        b"object",
        b"set",
        b"str",
        b"tuple",
    ],
    defines: &[
        (b"class", Kind::Type),
        (b"def", Kind::Function),
        (b"type", Kind::Type),
    ],
    line_ends,
    token,
    word,
    // `str(x)` is a call, and `type=x` names an argument.
    is_type: |lexer, _| !matches!(lexer.peek(0), b'(' | b'='),
    defined,
    ..PLAIN
};

/// The code in an f-string is not followed over a line's end: a bracket
/// someone has yet to close would turn all below it inside out.
fn line_ends(lexer: &mut Lexer<'_>) {
    while lexer.place.state.mode() == Mode::Code && lexer.place.state.brackets() > 0 {
        lexer.place.state = lexer.place.state.leave();
        if lexer.place.state.argument() & TRIPLE == 0 {
            lexer.ended();
        }
    }
}

fn token(lexer: &mut Lexer<'_>, byte: u8) -> bool {
    let prefix = lexer.run(lexer.at, |byte| {
        matches!(byte.to_ascii_lowercase(), b'b' | b'f' | b'r' | b't' | b'u')
    }) - lexer.at;
    let quote = lexer.peek(prefix);
    if prefix <= 2 && matches!(quote, b'"' | b'\'') {
        string(lexer, prefix, quote);
    } else if byte == b'@' && lexer.place.fresh && starts_word(lexer.peek(1)) {
        lexer.decorator();
    } else {
        return false;
    }
    true
}

/// Read a string with `prefix` letters before its `quote`.
fn string(lexer: &mut Lexer<'_>, prefix: usize, quote: u8) {
    let triple = lexer.peek(prefix + 1) == quote && lexer.peek(prefix + 2) == quote;
    let letters = &lexer.text[lexer.at..lexer.at + prefix];
    if letters
        .iter()
        .any(|b| matches!(b, b'f' | b'F' | b't' | b'T'))
    {
        let single = if quote == b'"' { 0 } else { APOSTROPHE };
        let (three, quotes) = if triple { (TRIPLE, 3) } else { (0, 1) };
        lexer.open(Mode::Holes, 0, single | three, prefix + quotes);
    } else if triple {
        lexer.open(Mode::Triple, 0, quote.into(), prefix + 3);
    } else {
        lexer.open(Mode::Quote, 0, quote.into(), prefix + 1);
    }
}

/// `match` and its like are only keywords where a statement starts.
fn word(lexer: &mut Lexer<'_>, from: usize) -> bool {
    let named = !lexer.place.fresh && RULES.contextual.contains(&lexer.since(from));
    if named {
        lexer.named(from);
    }
    named
}

/// Only a constant is told by its name.
fn defined(
    lexer: &Lexer<'_>,
    defining: Option<Kind>,
    _: Option<usize>,
    constant: bool,
) -> Option<Kind> {
    if defining.is_some() || !constant || lexer.place.indent > 0 {
        return defining;
    }
    let rest = lexer.ahead().trim_ascii_start();
    let set = rest.starts_with(b"=") && !rest.starts_with(b"==");
    (set || rest.starts_with(b":")).then_some(Kind::Value)
}
