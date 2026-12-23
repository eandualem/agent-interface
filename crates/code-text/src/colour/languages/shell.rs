//! The Bourne shell and those like it. What follows `<<` is text up to a line
//! of its own word, and starts below the line that asks for it.

use super::{Holes, PLAIN, Rules};
use crate::colour::{
    Class, Kind,
    scanner::{Lexer, blank, in_word, matching, starts_word},
    state::{LITERAL, MULTILINE, Mode},
};

pub(super) static RULES: Rules = Rules {
    endings: &[
        "sh",
        "bash",
        "zsh",
        "ksh",
        ".bashrc",
        ".bash_profile",
        ".profile",
        ".zshrc",
        ".zshenv",
        ".zprofile",
    ],
    programs: &["sh", "bash", "zsh", "ksh", "dash"],
    names: &["shell", "shellscript"],
    line_comment: Some(b"#"),
    holes: Some(Holes {
        quote: b'"',
        opener: b"$(",
        multiline: true,
        format: None,
    }),
    brackets: (b"(", b")"),
    keywords: &[
        b"break",
        b"case",
        b"continue",
        b"do",
        b"done",
        b"elif",
        b"else",
        b"esac",
        b"exit",
        b"export",
        b"false",
        b"fi",
        b"for",
        b"function",
        b"if",
        b"in",
        b"local",
        b"readonly",
        b"return",
        b"select",
        b"set",
        b"shift",
        b"then",
        b"trap",
        b"true",
        b"until",
        b"while",
    ],
    defines: &[(b"function", Kind::Function)],
    line_ends,
    token,
    mode: here,
    variable,
    ..PLAIN
};

/// The bits of a here-document's word.
const WORD: u32 = (1 << 22) - 1;
/// A here-document whose last line may be indented with tabs.
const TABBED: u32 = 1 << 22;
/// A here-document in which a `$` means nothing.
const AS_IT_IS: u32 = 1 << 23;

/// FNV-1a, cut to the bits a here-document has for its word, and never 0.
fn hash(word: &[u8]) -> u32 {
    let full = word.iter().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    });
    (full >> 22 ^ full) & WORD | 1
}

/// Into the first here-document this line asked for.
fn line_ends(lexer: &mut Lexer<'_>) {
    let [first, second, ..] = lexer.place.notes;
    if first != 0 && lexer.place.state.mode() == Mode::Code {
        let state = lexer.place.state.with(Mode::Heredoc, 0, first);
        lexer.place.state = state.with_waiting(second);
    }
}

fn token(lexer: &mut Lexer<'_>, byte: u8) -> bool {
    let from = lexer.at;
    let starts = matches!(
        lexer.behind(from),
        0 | b' ' | b'\t' | b';' | b'&' | b'|' | b'(' | b')' | b'{' | b'!' | b'`'
    );
    match byte {
        b'#' if !starts => lexer.punctuation(byte),
        b'\'' => lexer.open(Mode::Quote, MULTILINE | LITERAL, byte.into(), 1),
        b'"' => lexer.open(Mode::Holes, 0, 0, 1),
        b'\\' => {
            // All of the character behind it.
            let next = (from + 2).min(lexer.text.len());
            lexer.at = lexer.run(next, |byte| byte & 0xc0 == 0x80);
        }
        b'$' if lexer.peek(1) == b'\'' => {
            lexer.open(Mode::Quote, MULTILINE, b'\''.into(), 2);
        }
        b'$' => {
            let Some(end) = variable(lexer) else {
                lexer.punctuation(byte);
                return true;
            };
            lexer.at = end;
            lexer.emit(from, Class::Type);
            lexer.place.fresh = false;
        }
        b'<' if lexer.peek(1) == b'<' && lexer.peek(2) != b'<' => {
            lexer.at += 2;
            here_document(lexer, from);
            lexer.emit(from, Class::Punctuation);
        }
        b'<' if lexer.peek(1) == b'<' => {
            lexer.at += 3;
            lexer.emit(from, Class::Punctuation);
        }
        _ if in_word(byte) || matches!(byte, b'-' | b'.' | b'/' | b'~' | b'%' | b'+') => {
            lexer.at = lexer.run(from, |byte| {
                in_word(byte) && byte != b'$'
                    || matches!(byte, b'-' | b'.' | b'/' | b'~' | b'%' | b'+' | b':' | b'@')
            });
            command_word(lexer, from, starts);
        }
        _ => return false,
    }
    true
}

fn command_word(lexer: &mut Lexer<'_>, from: usize, starts: bool) {
    let word = lexer.since(from);
    if starts && RULES.keywords.binary_search(&word).is_ok() {
        lexer.place.defining = RULES.definition(word);
        return lexer.emit(from, Class::Keyword);
    }
    let defines = lexer.place.fresh && lexer.ahead().trim_ascii_start().starts_with(b"()");
    if lexer.place.defining.take().is_some() || defines {
        lexer.define(from..lexer.at, Kind::Function);
        lexer.emit(from, Class::Function);
    } else if word.iter().all(u8::is_ascii_digit) {
        lexer.emit(from, Class::Number);
    }
    lexer.place.fresh = false;
}

/// The end of the variable that starts with the `$` here.
fn variable(lexer: &Lexer<'_>) -> Option<usize> {
    match lexer.peek(1) {
        b'{' => matching(&lexer.ahead()[1..], b'{', b'}').map(|end| lexer.at + 1 + end),
        b'0'..=b'9' | b'?' | b'#' | b'@' | b'*' | b'!' | b'-' | b'$' => Some(lexer.at + 2),
        next if starts_word(next) => {
            Some(lexer.run(lexer.at + 1, |byte| in_word(byte) && byte != b'$'))
        }
        _ => None,
    }
}

/// Note the word after `<<` that ends a here-document, for the start of the next
/// line. There is room for two. A shift in arithmetic looks alike.
fn here_document(lexer: &mut Lexer<'_>, from: usize) {
    if lexer.text[..from].windows(2).any(|pair| pair == b"((") {
        return;
    }
    let tabbed = lexer.peek(0) == b'-';
    lexer.at += usize::from(tabbed);
    let mut word = lexer.run(lexer.at, blank);
    let quote = lexer.text.get(word).copied().unwrap_or(0);
    let end = match quote {
        b'\'' | b'"' => {
            word += 1;
            lexer.run(word, |byte| byte != quote)
        }
        _ => {
            word += usize::from(quote == b'\\');
            lexer.run(word, |byte| in_word(byte) || matches!(byte, b'-' | b'.'))
        }
    };
    let quoted = matches!(quote, b'\'' | b'"' | b'\\');
    let shift = quote.is_ascii_digit() || lexer.text[end..].starts_with(b"))");
    if word == end || (shift && !quoted) {
        return;
    }
    let document = hash(&lexer.text[word..end])
        | if tabbed { TABBED } else { 0 }
        | if quoted { AS_IT_IS } else { 0 };
    let mut documents = lexer.place.notes[..2].iter_mut();
    if let Some(free) = documents.find(|known| **known == 0) {
        *free = document;
    }
}

/// Go on in a here-document that began at `from`.
fn here(lexer: &mut Lexer<'_>, mut from: usize) {
    let document = lexer.place.state.argument();
    // Only a whole line can end it, so later pieces of one do not look.
    let ends = lexer.place.last == 0 && {
        let mut line = lexer.text.trim_ascii_end();
        if document & TABBED != 0 {
            line = &line[line.iter().take_while(|byte| **byte == b'\t').count()..];
        }
        hash(line) == document & WORD
    };
    if ends {
        lexer.stop();
        lexer.emit(from, Class::String);
        match lexer.place.state.waiting() {
            0 => lexer.ended(),
            next => {
                let state = lexer.place.state.with(Mode::Heredoc, 0, next);
                lexer.place.state = state.with_waiting(0);
            }
        }
        return;
    }
    while document & AS_IT_IS == 0
        && let Some(found) = memchr::memchr2(b'\\', b'$', lexer.rest())
    {
        lexer.at += found;
        if lexer.peek(0) == b'\\' {
            lexer.at = (lexer.at + 2).min(lexer.text.len());
        } else if !lexer.variable_in_string(&mut from) {
            lexer.at += 1;
        }
    }
    lexer.stop();
    lexer.emit(from, Class::String);
}
