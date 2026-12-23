//! The words of each language that mean something to [`super::Lexer`]. Every
//! list is sorted, for a binary search.

use super::{Kind, Language};

/// Always a keyword, unless it follows a dot.
pub(super) fn keywords(language: Language) -> &'static [&'static [u8]] {
    match language {
        Language::Rust => &[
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
        Language::Script => &[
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
        Language::Python => &[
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
        Language::Shell => &[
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
        Language::Json => &[b"false", b"null", b"true"],
        Language::Toml => &[b"false", b"true"],
    }
}

/// A keyword only where another word or value follows it: `type Name`, but
/// not `type = 1` or `type:`.
pub(super) fn contextual(language: Language) -> &'static [&'static [u8]] {
    match language {
        Language::Rust => &[b"union"],
        Language::Script => &[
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
        Language::Python => &[b"case", b"match", b"type"],
        Language::Shell | Language::Json | Language::Toml => &[],
    }
}

/// A keyword that can stand in front of a definition or a method.
pub(super) fn modifier(language: Language, word: &[u8]) -> bool {
    match language {
        Language::Rust => matches!(word, b"pub" | b"unsafe"),
        Language::Script => matches!(
            word,
            b"abstract"
                | b"async"
                | b"get"
                | b"override"
                | b"private"
                | b"protected"
                | b"public"
                | b"readonly"
                | b"set"
                | b"static"
        ),
        _ => false,
    }
}

/// What the name after a keyword is.
pub(super) fn defines(language: Language, word: &[u8]) -> Option<Kind> {
    Some(match (language, word) {
        (Language::Rust, b"fn")
        | (Language::Script | Language::Shell, b"function")
        | (Language::Python, b"def") => Kind::Function,
        (Language::Rust, b"struct" | b"enum" | b"union" | b"trait" | b"type")
        | (Language::Script, b"class" | b"interface" | b"type" | b"enum")
        | (Language::Python, b"class" | b"type") => Kind::Type,
        (Language::Rust, b"mod") | (Language::Script, b"namespace") => Kind::Module,
        (Language::Rust, b"const" | b"static") | (Language::Script, b"const" | b"let" | b"var") => {
            Kind::Value
        }
        _ => return None,
    })
}
