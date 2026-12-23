//! JavaScript and TypeScript.

mod elements;

use super::{Holes, PLAIN, Rules};
use crate::colour::{
    Before, Class, Kind,
    scanner::{Lexer, blank, in_word, matching, starts_word},
    state::Mode,
};

/// JavaScript, and TypeScript where it can hold elements.
pub(super) static SCRIPT: Rules = Rules {
    endings: &["js", "jsx", "mjs", "cjs", "tsx"],
    programs: &["node", "deno", "bun"],
    names: &["javascript"],
    line_starts: elements::line_starts,
    token: |lexer, byte| elements::token(lexer, byte) || token(lexer, byte),
    mode: elements::mode,
    ..SHARED
};

/// TypeScript without elements, where `<T>` is always a type.
pub(super) static TYPESCRIPT: Rules = Rules {
    endings: &["ts", "mts", "cts"],
    names: &["typescript"],
    ..SHARED
};

const SHARED: Rules = Rules {
    line_comment: Some(b"//"),
    block_comment: Some((b"/*", b"*/")),
    holes: Some(Holes {
        quote: b'`',
        opener: b"${",
        multiline: true,
        format: None,
    }),
    brackets: (b"{", b"}"),
    keywords: &[
        b"await",
        b"break",
        b"case",
        b"catch",
        b"class",
        b"const",
        b"continue",
        b"debugger",
        b"default",
        b"delete",
        b"do",
        b"else",
        b"export",
        b"extends",
        b"false",
        b"finally",
        b"for",
        b"function",
        b"if",
        b"import",
        b"in",
        b"instanceof",
        b"let",
        b"new",
        b"null",
        b"return",
        b"super",
        b"switch",
        b"this",
        b"throw",
        b"true",
        b"try",
        b"typeof",
        b"undefined",
        b"var",
        b"void",
        b"while",
        b"with",
        b"yield",
    ],
    contextual: &[
        b"abstract",
        b"as",
        b"async",
        b"declare",
        b"enum",
        b"from",
        b"get",
        b"implements",
        b"infer",
        b"interface",
        b"is",
        b"keyof",
        b"namespace",
        b"of",
        b"override",
        b"private",
        b"protected",
        b"public",
        b"readonly",
        b"satisfies",
        b"set",
        b"static",
        b"type",
    ],
    values: &[b"false", b"null", b"super", b"this", b"true", b"undefined"],
    // `URL` looks like a constant.
    types: &[
        b"URL", b"any", b"bigint", b"boolean", b"never", b"number", b"object", b"string",
        b"symbol", b"unknown",
    ],
    defines: &[
        (b"class", Kind::Type),
        (b"const", Kind::Value),
        (b"enum", Kind::Type),
        (b"function", Kind::Function),
        (b"interface", Kind::Type),
        (b"let", Kind::Value),
        (b"namespace", Kind::Module),
        (b"type", Kind::Type),
        (b"var", Kind::Value),
    ],
    modifiers: &[
        b"abstract",
        b"async",
        b"get",
        b"override",
        b"private",
        b"protected",
        b"public",
        b"readonly",
        b"set",
        b"static",
    ],
    // `*rows() {` is a method.
    signs: b"*",
    generic_call: Some(b"<"),
    token,
    word,
    is_type,
    defined,
    ..PLAIN
};

fn token(lexer: &mut Lexer<'_>, byte: u8) -> bool {
    match byte {
        b'/' => return lexer.comment_starts() || expression(lexer),
        b'`' => lexer.open(Mode::Holes, 0, 0, 1),
        b'"' | b'\'' => lexer.open(Mode::Quote, 0, byte.into(), 1),
        b'@' if starts_word(lexer.peek(1)) => lexer.decorator(),
        b'#' if starts_word(lexer.peek(1)) => {
            let from = lexer.at;
            lexer.at = lexer.run(from + 1, in_word);
            lexer.named(from);
        }
        _ => return false,
    }
    true
}

/// A regular expression, where one can stand and one ends on this line.
fn expression(lexer: &mut Lexer<'_>) -> bool {
    let first = lexer.place.before == Before::Nothing;
    if matches!(lexer.place.before, Before::Value | Before::Dot) || (first && blank(lexer.peek(1)))
    {
        return false;
    }
    let ahead = lexer.ahead();
    let mut end = 1;
    let mut listed = false;
    loop {
        match ahead.get(end) {
            None => return false,
            Some(b'\\') => end += 1,
            Some(b'[') => listed = true,
            Some(b']') => listed = false,
            Some(b'/') if !listed => break,
            _ => {}
        }
        end += 1;
    }
    let from = lexer.at;
    lexer.at = lexer.run(from + end + 1, |byte| byte.is_ascii_alphabetic());
    lexer.emit(from, Class::String);
    lexer.place.before = Before::Value;
    lexer.place.fresh = false;
    true
}

/// A method with the name of a keyword: `delete(key) {`.
fn word(lexer: &mut Lexer<'_>, from: usize) -> bool {
    let named = lexer.place.fresh
        && matches!(lexer.since(from), b"delete" | b"return" | b"throw")
        && lexer.peek(0) == b'('
        && method(&lexer.onward());
    if named {
        lexer.named(from);
    }
    named
}

/// `string` and `number` are also names people give to values.
fn is_type(lexer: &Lexer<'_>, from: usize) -> bool {
    lexer.text[from].is_ascii_uppercase() || where_types_stand(lexer, from)
}

/// Whether the word from `from` to here stands where TypeScript has a type.
fn where_types_stand(lexer: &Lexer<'_>, from: usize) -> bool {
    let line = &lexer.text[..from];
    let before = line.trim_ascii_end();
    let after = lexer.ahead();
    let one = |sign: u8| before.ends_with(&[sign]) && !before.ends_with(&[sign, sign]);
    let words: [&[u8]; 4] = [b" as", b" extends", b" is", b" satisfies"];
    let start = line.trim_ascii_start();
    let start = start.strip_prefix(b"export ").unwrap_or(start);
    !matches!(after.first(), Some(b'(' | b'.' | b':'))
        && (one(b':')
            || one(b'|')
            || one(b'&')
            || line.ends_with(b"<")
            || words.iter().any(|word| before.ends_with(word))
            || after.starts_with(b">")
            || after.starts_with(b"[]")
            || after.starts_with(b" | ")
            || start.starts_with(b"type "))
}

fn defined(
    lexer: &Lexer<'_>,
    defining: Option<Kind>,
    arguments: Option<usize>,
    _: bool,
) -> Option<Kind> {
    match defining {
        Some(Kind::Value) if holds_function(&lexer.onward()) => Some(Kind::Function),
        Some(Kind::Value) => (lexer.place.indent == 0).then_some(Kind::Value),
        // `import { type Row }` and `import type Row from` name nothing new.
        Some(Kind::Type) => {
            let rest = lexer.ahead().trim_ascii_start();
            let brought = matches!(rest.first(), Some(b',' | b'}'))
                || rest.starts_with(b"from ")
                || rest.starts_with(b"as ");
            (!brought).then_some(Kind::Type)
        }
        Some(kind) => Some(kind),
        None => arguments
            .is_some_and(|start| method(&lexer.onward()[start..]))
            .then_some(Kind::Function),
    }
}

/// Whether what follows the name of a variable sets it to a function, past a
/// type it may have: `: Load = async (id) =>`.
fn holds_function(rest: &[u8]) -> bool {
    let mut depth = 0;
    let mut at = 0;
    loop {
        match rest.get(at) {
            None => return false,
            Some(b'=') if rest.get(at + 1) == Some(&b'>') => at += 1,
            Some(b'=') if depth == 0 => break,
            Some(b';' | b',' | b'\n') if depth == 0 => return false,
            Some(b'(' | b'[' | b'{' | b'<') => depth += 1,
            Some(b')' | b']' | b'}' | b'>') if depth == 0 => return false,
            Some(b')' | b']' | b'}' | b'>') => depth -= 1,
            Some(_) => {}
        }
        at += 1;
    }
    let mut value = rest[at + 1..].trim_ascii_start();
    if let Some(after) = value.strip_prefix(b"async")
        && after.first().is_none_or(|byte| !in_word(*byte))
    {
        value = after.trim_ascii_start();
    }
    let word = value.iter().take_while(|byte| in_word(**byte)).count();
    let end = match value.first() {
        Some(b'<') => {
            return matching(value, b'<', b'>').is_some_and(|end| value[end..].starts_with(b"("));
        }
        Some(b'(') => match matching(value, b'(', b')') {
            Some(end) => end,
            None => return false,
        },
        _ if &value[..word] == b"function" => return true,
        _ => word,
    };
    let after = value[end..].trim_ascii_start();
    after.starts_with(b"=>") || (word == 0 && end > 0 && after.starts_with(b":"))
}

/// Whether a body or a type follows the arguments, as in `name(a, b) {`.
fn method(rest: &[u8]) -> bool {
    matching(rest, b'(', b')').is_some_and(|end| {
        let after = rest[end..].iter().find(|byte| !blank(**byte));
        matches!(after, Some(b'{' | b':'))
    })
}
