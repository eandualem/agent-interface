//! Colours and names, one line at a time.
//!
//! A `Lexer` is not a parser: it tells words, strings and comments apart by
//! simple rules per language. All it carries from one line to the next is a
//! [`State`], so a line can be coloured alone, and after an edit the lines
//! below need another look only until a state comes out as it was. A very long
//! line is taken in pieces, each from a [`Place`] inside it. A language can
//! hold another: the lines of a fence in Markdown are read by the rules of the
//! language that the fence names.

mod guests;
mod languages;
mod names;
mod scanner;
mod state;

#[cfg(test)]
mod tests;

use std::{ops::Range, path::Path};

use guests::Inside;
use scanner::Lexer;
pub use state::State;

/// A language whose files are coloured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    /// Rust.
    Rust,
    /// JavaScript, and TypeScript where it can hold JSX.
    Script,
    /// TypeScript without JSX, where `<T>` is always a type.
    TypeScript,
    /// Python.
    Python,
    /// The Bourne shell and those like it.
    Shell,
    /// JSON, also with comments.
    Json,
    /// TOML.
    Toml,
    /// Markdown.
    Markdown,
    /// YAML.
    Yaml,
}

/// What a piece of a line is. Text that is none of these has no span.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    /// A word of the language, and a key in JSON and TOML.
    Keyword,
    /// A type, a lifetime, a shell variable or a TOML table.
    Type,
    /// A function where it is defined or called, a macro or a decorator.
    Function,
    /// A comment.
    Comment,
    /// Punctuation, and a Rust attribute.
    Punctuation,
    /// A string, a character or a regular expression.
    String,
    /// A number, or a constant by its capitals.
    Number,
    /// The text of a heading.
    Heading,
    /// Text that stands out.
    Strong,
    /// Text that is stressed.
    Emphasis,
    /// Text that is both.
    StrongEmphasis,
    /// Code in a line of text.
    Literal,
    /// The text of a link.
    Link,
}

/// What a name in a file stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A function or method.
    Function,
    /// A type, class, trait or interface.
    Type,
    /// A module or namespace.
    Module,
    /// A constant or static.
    Value,
    /// A Rust `impl` block, named by all that it is for.
    Implementation,
    /// A TOML table.
    Section,
    /// A heading and all below it, up to the next of its level or a higher one.
    Heading,
}

/// Takes what a line holds, in order. Ranges are bytes of the line.
pub trait Sink {
    /// A piece that has a colour.
    fn span(&mut self, range: Range<usize>, class: Class);
    /// A name defined here, on a line indented by `indent` bytes. For a heading
    /// that is its level.
    fn name(&mut self, range: Range<usize>, kind: Kind, indent: usize);
}

impl Language {
    /// The language of a file, by its name or by the program its first line
    /// asks for.
    pub fn of(path: &Path, first_line: &[u8]) -> Option<Self> {
        languages::of(path, first_line)
    }

    /// The language that the words after a fence in Markdown name, as in
    /// `rust,ignore` or `js title=a`. `None` if they name none that is known.
    pub fn named(info: &[u8]) -> Option<Self> {
        languages::of_fence(info)
    }

    /// What starts a comment that goes on to the end of the line.
    pub fn line_comment(self) -> Option<&'static [u8]> {
        languages::rules(self).line_comment
    }

    /// What starts and what ends a comment that can go over many lines.
    pub fn block_comment(self) -> Option<(&'static [u8], &'static [u8])> {
        languages::rules(self).block_comment
    }

    /// The language of a line that starts in `state` in a file of this one, by
    /// at least its first [`AHEAD`] bytes and one more, or all there are.
    /// `None` for a fence whose language is not known.
    pub(crate) fn of_line(self, state: State, line: &[u8]) -> Option<Self> {
        guests::language_of(self, state, line)
    }

    /// Whether a line that stands as far left as a definition still belongs
    /// to it, by what the language says.
    pub(crate) fn is_clause(self, line: &[u8]) -> bool {
        languages::rules(self).clauses.contains(&line)
    }

    /// Read one line, without its line feed, that starts in `state`. Returns
    /// the state the next line starts in, which never depends on `below`.
    ///
    /// `below` is what follows the line feed, at least [`AHEAD`] bytes of it
    /// or up to the end. It tells whether a name whose arguments are on the
    /// next lines is a function. So an edit can change names and colours as
    /// far above it, but no state.
    pub fn line(self, state: State, text: &[u8], below: &[u8], out: &mut impl Sink) -> State {
        let mut place = Place::start(state);
        self.piece(&mut place, text, below, text.len(), out);
        place.state
    }

    /// Read a line from `place` on for `length` bytes, and to the end of the
    /// token there. Returns how many bytes that was, and moves `place` along.
    /// `text` starts at `place`, as do the ranges given to `out`. It goes to
    /// the end of the line, or at least [`AHEAD`] bytes past `length`; `below`
    /// is as for [`Language::line`], and empty where the line's end is not in
    /// `text`. Once the end is reached, `place` holds the state the next line
    /// starts in.
    pub fn piece(
        self,
        place: &mut Place,
        text: &[u8],
        below: &[u8],
        length: usize,
        out: &mut impl Sink,
    ) -> usize {
        let from = if place.started {
            0
        } else {
            guests::line_starts(self, place, text, out)
        };
        if from >= length && from < text.len() {
            // All of this piece belongs to the languages around.
            return from;
        }
        let rest = &text[from..];
        if place.last == 0 {
            place.indent = rest
                .iter()
                .position(|byte| !matches!(byte, b' ' | b'\t'))
                .unwrap_or(rest.len());
        }
        let mut inside;
        let (below, out): (&[u8], &mut dyn Sink) = if place.state.guests.depth() == 0 {
            (below, out)
        } else {
            // What follows can be the end of the guest, or a mark of a quote.
            inside = Inside { out, from };
            (b"", &mut inside)
        };
        let mut lexer = Lexer {
            rules: guests::rules(self, place.state),
            text: rest,
            below,
            at: 0,
            end: length.min(text.len()).saturating_sub(from),
            place: *place,
            out,
        };
        lexer.read();
        let read = lexer.at;
        *place = lexer.place;
        place.read += read;
        if let Some(last) = rest[..read].last() {
            place.last = *last;
        }
        from + read
    }
}

/// How far past a word is looked, to tell a method from a call or a regular
/// expression from a division. Without an end to this, one line of a megabyte
/// would be searched again for each such word.
pub const AHEAD: usize = 1024;

/// Where a line is taken up again: its [`State`] there, and what the words
/// before say about the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    state: State,
    /// The languages around were asked whether they go on in this line.
    started: bool,
    /// How much of the line this language has read.
    read: usize,
    /// The line is no longer than [`AHEAD`]. What needs all of a line to tell
    /// is only looked for in such a one: of a longer one the view sees a part,
    /// and would find something else than the background.
    short: bool,
    /// The byte before in this language, 0 at the start of a line.
    last: u8,
    /// How far the line is indented.
    indent: usize,
    /// Only words that can stand before a definition have come so far.
    fresh: bool,
    before: Before,
    /// The word before says that a name follows, and of what.
    defining: Option<Kind>,
    /// What the language itself has to remember up to the end of the line.
    notes: [u32; 4],
}

impl Place {
    /// The start of a line.
    pub fn start(state: State) -> Self {
        Self {
            state,
            started: false,
            read: 0,
            short: false,
            last: 0,
            indent: 0,
            fresh: true,
            before: Before::Nothing,
            defining: None,
            notes: [0; 4],
        }
    }

    /// The state here. At the end of a line, the one the next starts in.
    pub fn state(&self) -> State {
        self.state
    }
}

/// The token before, as far as the next one depends on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Before {
    Nothing,
    /// Something a division can follow.
    Value,
    Operator,
    Dot,
}
