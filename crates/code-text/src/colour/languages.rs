//! The languages and how each is told apart. Adding one is a file here with
//! its [`Rules`], its [`Language`] and a line in each of the two lists below.

mod json;
mod markdown;
mod python;
mod rust;
mod script;
mod shell;
mod toml;
mod yaml;

use std::path::Path;

use super::{Kind, Language, scanner::Lexer, state::State};

/// All that is special about a language. What it leaves out is [`PLAIN`].
///
/// Lists of words are sorted, for a binary search. Words, numbers, comments
/// and punctuation are read for all languages alike; a function is only for
/// what its lists cannot say.
pub(super) struct Rules {
    /// How names of its files end, in small letters. A name without a dot
    /// after its first letter is its own ending.
    pub(super) endings: &'static [&'static str],
    /// Files it is known by whatever their ending is for.
    pub(super) files: &'static [&'static str],
    /// The programs that run it. A `*` stands for any rest of the name.
    pub(super) programs: &'static [&'static str],
    /// What else people call it, in small letters.
    pub(super) names: &'static [&'static str],

    /// What starts a comment that goes on to the end of the line.
    pub(super) line_comment: Option<&'static [u8]>,
    /// What starts and ends a comment, also over many lines.
    pub(super) block_comment: Option<(&'static [u8], &'static [u8])>,
    /// Whether a block comment in another has to end first.
    pub(super) nested_comments: bool,
    /// The string that can hold code.
    pub(super) holes: Option<Holes>,
    /// The brackets that open and close while code stands in something else.
    pub(super) brackets: (&'static [u8], &'static [u8]),

    /// Always a keyword, unless it follows a dot.
    pub(super) keywords: &'static [&'static [u8]],
    /// A keyword only where another word or value follows it: `type Name`, but
    /// not `type = 1` or `type:`.
    pub(super) contextual: &'static [&'static [u8]],
    /// Keywords that are a value, which a division can follow.
    pub(super) values: &'static [&'static [u8]],
    /// A type of the language itself, whose name does not show it.
    pub(super) types: &'static [&'static [u8]],

    /// What the name after a keyword is.
    pub(super) defines: &'static [(&'static [u8], Kind)],
    /// Keywords between such a one and the name.
    pub(super) between: &'static [&'static [u8]],
    /// Keywords that can stand in front of a definition or a method.
    pub(super) modifiers: &'static [&'static [u8]],
    /// Signs that can stand there too.
    pub(super) signs: &'static [u8],
    /// Whether a value is only defined at the start of a line.
    pub(super) values_first: bool,
    /// What stands between a name and the types it is called with.
    pub(super) generic_call: Option<&'static [u8]>,
    /// Lines that still belong to the definition above, though they stand as
    /// far left.
    pub(super) clauses: &'static [&'static [u8]],

    /// At the start of a line in its guest: read what still belongs to the
    /// language itself, and say whether the guest goes on after that. Where it
    /// does not, what was not read is read as any other line.
    pub(super) guest_goes_on: fn(&mut Lexer<'_>) -> bool,
    /// Before anything else in a line is read.
    pub(super) line_starts: fn(&mut Lexer<'_>),
    /// Once all of a line was read.
    pub(super) line_ends: fn(&mut Lexer<'_>),
    /// Read a token that only this language has. False if there is none.
    pub(super) token: fn(&mut Lexer<'_>, u8) -> bool,
    /// Go on in a mode that only this language has, from where it began.
    pub(super) mode: fn(&mut Lexer<'_>, usize),
    /// Read a word that means more than its lists say, from where it began to
    /// here. False if it does not.
    pub(super) word: fn(&mut Lexer<'_>, usize) -> bool,
    /// Whether what ends here is a key.
    pub(super) key: fn(&Lexer<'_>) -> bool,
    /// The end of the variable that starts here, in code or in a string.
    pub(super) variable: fn(&Lexer<'_>) -> Option<usize>,
    /// Whether one of its types, from where it began to here, is meant as one.
    pub(super) is_type: fn(&Lexer<'_>, usize) -> bool,
    /// What a name defines: by the keyword before it, by where its arguments
    /// begin, and by whether it is all capitals.
    pub(super) defined: fn(&Lexer<'_>, Option<Kind>, Option<usize>, bool) -> Option<Kind>,
}

/// A string that can hold code.
pub(super) struct Holes {
    /// What ends it.
    pub(super) quote: u8,
    /// What starts the code in it: a sign and its bracket, or only a bracket,
    /// which stands for itself where there are two.
    pub(super) opener: &'static [u8],
    /// Whether it goes on over the end of a line.
    pub(super) multiline: bool,
    /// What ends the code before its bracket does.
    pub(super) format: Option<u8>,
}

impl Rules {
    /// What the name after a keyword is.
    pub(super) fn definition(&self, keyword: &[u8]) -> Option<Kind> {
        let found = self
            .defines
            .binary_search_by_key(&keyword, |(word, _)| *word);
        found.ok().map(|at| self.defines[at].1)
    }
}

/// A language about which nothing is special.
const PLAIN: Rules = Rules {
    endings: &[],
    files: &[],
    programs: &[],
    names: &[],
    line_comment: None,
    block_comment: None,
    nested_comments: false,
    holes: None,
    brackets: (b"", b""),
    keywords: &[],
    contextual: &[],
    values: &[],
    types: &[],
    defines: &[],
    between: &[],
    modifiers: &[],
    signs: b"",
    values_first: false,
    generic_call: None,
    clauses: &[],
    guest_goes_on: |_| false,
    line_starts: |_| {},
    line_ends: |_| {},
    token: |_, _| false,
    mode: |lexer, _| lexer.place.state = State::start(lexer.place.state.guests),
    word: |_, _| false,
    key: |_| false,
    variable: |_| None,
    is_type: |_, _| true,
    defined: |_, defining, _, _| defining,
};

/// A language that is not known. A wrong colour would be worse than none.
pub(super) static UNKNOWN: Rules = Rules {
    token: prose,
    ..PLAIN
};

/// Read all of a piece as text without a colour.
fn prose(lexer: &mut Lexer<'_>, _: u8) -> bool {
    lexer.stop();
    true
}

/// Every language, to find the one of a file or of a name. A guest is known by
/// its place here, which has room for 62.
pub(super) const ALL: [Language; 9] = [
    Language::Rust,
    Language::Script,
    Language::TypeScript,
    Language::Python,
    Language::Shell,
    Language::Json,
    Language::Toml,
    Language::Markdown,
    Language::Yaml,
];

pub(super) fn rules(language: Language) -> &'static Rules {
    match language {
        Language::Rust => &rust::RULES,
        Language::Script => &script::SCRIPT,
        Language::TypeScript => &script::TYPESCRIPT,
        Language::Python => &python::RULES,
        Language::Shell => &shell::RULES,
        Language::Json => &json::RULES,
        Language::Toml => &toml::RULES,
        Language::Markdown => &markdown::RULES,
        Language::Yaml => &yaml::RULES,
    }
}

/// The language of a file, by its name or by the program its first line asks
/// for.
pub(super) fn of(path: &Path, first_line: &[u8]) -> Option<Language> {
    let name = path.file_name()?.to_str().unwrap_or_default();
    let ending = path.extension().and_then(|e| e.to_str()).unwrap_or(name);
    let ending = ending.to_ascii_lowercase();
    let named =
        |rules: &Rules| rules.endings.contains(&ending.as_str()) || rules.files.contains(&name);
    let known = ALL.into_iter().find(|language| named(rules(*language)));
    known.or_else(|| {
        let program = program(first_line)?;
        ALL.into_iter()
            .find(|language| runs(rules(*language), program))
    })
}

/// The language that the words after a fence in Markdown name.
pub(super) fn of_fence(info: &[u8]) -> Option<Language> {
    named(&info[markdown::language_word(info)])
}

/// The language someone means by a name, as after a fence in Markdown.
fn named(name: &[u8]) -> Option<Language> {
    let name = std::str::from_utf8(name).ok()?.to_ascii_lowercase();
    ALL.into_iter().find(|language| {
        let rules = rules(*language);
        rules.names.contains(&name.as_str())
            || rules.endings.contains(&name.as_str())
            || runs(rules, &name)
    })
}

/// The program a first line asks for.
fn program(first_line: &[u8]) -> Option<&str> {
    std::str::from_utf8(first_line.strip_prefix(b"#!")?)
        .ok()?
        .split_whitespace()
        .map(|word| word.rsplit('/').next().unwrap_or(word))
        .find(|word| *word != "env" && !word.starts_with('-'))
}

fn runs(rules: &Rules, program: &str) -> bool {
    rules
        .programs
        .iter()
        .any(|known| match known.strip_suffix('*') {
            Some(start) => program.starts_with(start),
            None => program == *known,
        })
}
