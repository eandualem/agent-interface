//! Colours and names, one line at a time.
//!
//! A [`Lexer`] is not a parser: it tells words, strings and comments apart by
//! simple rules per language. All it carries from one line to the next is a
//! [`State`], so a line can be coloured alone, and after an edit the lines
//! below need another look only until a state comes out as it was. A very long
//! line is taken in pieces, each from a [`Place`] inside it.

mod words;

#[cfg(test)]
mod tests;

use std::{ops::Range, path::Path};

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
}

/// Takes what a line holds, in order. Ranges are bytes of the line.
pub trait Sink {
    /// A piece that has a colour.
    fn span(&mut self, range: Range<usize>, class: Class);
    /// A name defined here, on a line indented by `indent` bytes.
    fn name(&mut self, range: Range<usize>, kind: Kind, indent: usize);
}

/// What a line starts inside of: nothing, a comment, or a string and the code
/// around it. The default is the start of a file.
///
/// From the lowest bit: the mode (4), flags (4), what the mode needs to know
/// (24), the shell's here-document after this one (24), and up to six frames
/// (12 each, the innermost lowest). A frame is what the code here stands in: a
/// template around `${…}`, a tag or an element around `{…}`, or a TOML list.
/// It holds its open brackets (5), how many elements are open (5) and what it
/// is (2). A frame without brackets is a tag around a string or comment. A
/// seventh frame inside the others is coloured as what is around it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State(u128);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Code,
    /// A block comment, and how deep.
    Comment,
    /// A string up to the quote it holds.
    Quote,
    /// A Rust raw string, and its number of `#`.
    Raw,
    /// A string up to three of the quote it holds.
    Triple,
    /// A string that can hold code: a template, a shell's double quotes, or a
    /// Python f-string, which holds [`APOSTROPHE`] and [`TRIPLE`].
    Holes,
    /// A shell's here-document: a hash of the word that ends it, [`TABBED`]
    /// and [`AS_IT_IS`].
    Heredoc,
    /// A comment to the end of the line.
    Remark,
    /// The text between tags, and how many elements are open.
    Text,
    /// A tag, how many elements are open around it, and [`CLOSING`].
    Tag,
}

/// A string that goes on over the end of a line without a backslash.
const MULTILINE: u128 = 1 << 4;
/// A string in which a backslash means nothing.
const LITERAL: u128 = 1 << 5;

/// An f-string in single quotes.
const APOSTROPHE: u32 = 1;
/// An f-string that ends at three quotes.
const TRIPLE: u32 = 2;

/// The bits of a here-document's word.
const WORD: u32 = (1 << 22) - 1;
/// A here-document whose last line may be indented with tabs.
const TABBED: u32 = 1 << 22;
/// A here-document in which a `$` means nothing.
const AS_IT_IS: u32 = 1 << 23;

/// The most elements that are counted in each other, or brackets in a frame.
const DEEPEST: u32 = 31;
/// The tag that ends an element.
const CLOSING: u32 = 1 << 5;

const WAITING: u32 = 32;
const FRAMES: u32 = 56;
const FRAME: u32 = 12;

impl State {
    fn mode(self) -> Mode {
        match self.0 & 0xf {
            1 => Mode::Comment,
            2 => Mode::Quote,
            3 => Mode::Raw,
            4 => Mode::Triple,
            5 => Mode::Holes,
            6 => Mode::Heredoc,
            7 => Mode::Remark,
            8 => Mode::Text,
            9 => Mode::Tag,
            _ => Mode::Code,
        }
    }

    fn argument(self) -> u32 {
        (self.0 >> 8) as u32 & 0xff_ffff
    }

    fn is(self, flag: u128) -> bool {
        self.0 & flag != 0
    }

    /// Something else in the same frames.
    fn with(self, mode: Mode, flags: u128, argument: u32) -> Self {
        let around = self.0 >> WAITING << WAITING;
        Self(around | u128::from(argument & 0xff_ffff) << 8 | flags | mode as u128)
    }

    /// The here-document that starts where this one ends, or 0.
    fn waiting(self) -> u32 {
        (self.0 >> WAITING) as u32 & 0xff_ffff
    }

    fn with_waiting(self, document: u32) -> Self {
        Self(self.0 & !(0xff_ffff << WAITING) | u128::from(document) << WAITING)
    }

    /// The open brackets of the innermost frame, 0 without one.
    fn brackets(self) -> u32 {
        (self.0 >> FRAMES) as u32 & DEEPEST
    }

    fn with_brackets(self, count: u32) -> Self {
        let kept = self.0 & !(u128::from(DEEPEST) << FRAMES);
        Self(kept | u128::from(count.min(DEEPEST)) << FRAMES)
    }

    /// Into code framed by what is here, or `None` where six frames are open.
    fn enter(self, brackets: u32) -> Option<Self> {
        let kind = match self.mode() {
            Mode::Holes => 1,
            Mode::Text => 2,
            Mode::Tag => 3,
            _ => 0,
        };
        let frame = kind << 10 | (self.argument() & DEEPEST) << 5 | brackets;
        let frames = self.0 >> FRAMES;
        (frames >> (5 * FRAME) == 0)
            .then_some(Self((frames << FRAME | u128::from(frame)) << FRAMES))
    }

    /// Back into what the innermost frame is.
    fn leave(self) -> Self {
        let frame = (self.0 >> FRAMES) as u32;
        let mode = match frame >> 10 & 3 {
            1 => Mode::Holes,
            2 => Mode::Text,
            3 => Mode::Tag,
            _ => Mode::Code,
        };
        Self(self.0 >> FRAMES >> FRAME << FRAMES).with(mode, 0, frame >> 5 & DEEPEST)
    }

    /// What goes on after a string or comment: code, or the tag around it.
    fn ended(self) -> Self {
        if self.brackets() == 0 {
            self.leave()
        } else {
            self.with(Mode::Code, 0, 0)
        }
    }

    /// Whether this is in no string or comment.
    pub(crate) fn in_code(self) -> bool {
        matches!(self.mode(), Mode::Code | Mode::Text | Mode::Tag)
    }

    /// Whether this is in an element, and in no template.
    fn in_element(self) -> bool {
        let mut inside = match self.mode() {
            Mode::Text | Mode::Tag => true,
            Mode::Code => false,
            // The value of an attribute, right in its tag.
            Mode::Quote if self.brackets() == 0 => false,
            _ => return false,
        };
        let mut frames = self.0 >> FRAMES;
        while frames != 0 {
            if frames >> 10 & 3 < 2 {
                return false;
            }
            inside = true;
            frames >>= FRAME;
        }
        inside
    }
}

impl Language {
    /// The language of a file, by its name or by the program its first line
    /// asks for.
    pub fn of(path: &Path, first_line: &[u8]) -> Option<Self> {
        let name = path.file_name()?.to_str().unwrap_or_default();
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or(name);
        Some(match extension.to_ascii_lowercase().as_str() {
            "rs" => Self::Rust,
            "js" | "jsx" | "mjs" | "cjs" | "tsx" => Self::Script,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "py" | "pyi" | "pyw" => Self::Python,
            "sh" | "bash" | "zsh" | "ksh" | ".bashrc" | ".bash_profile" | ".profile" | ".zshrc"
            | ".zshenv" | ".zprofile" => Self::Shell,
            "json" | "jsonc" | "json5" | "ipynb" | "webmanifest" => Self::Json,
            "toml" => Self::Toml,
            "lock" if matches!(name, "Cargo.lock" | "poetry.lock" | "uv.lock") => Self::Toml,
            _ => return Self::asked_for(first_line),
        })
    }

    fn asked_for(first_line: &[u8]) -> Option<Self> {
        let line = std::str::from_utf8(first_line.strip_prefix(b"#!")?).ok()?;
        let program = line
            .split_whitespace()
            .map(|word| word.rsplit('/').next().unwrap_or(word))
            .find(|word| *word != "env" && !word.starts_with('-'))?;
        match program {
            "sh" | "bash" | "zsh" | "ksh" | "dash" => Some(Self::Shell),
            "node" | "deno" | "bun" => Some(Self::Script),
            _ if program.starts_with("python") => Some(Self::Python),
            _ => None,
        }
    }

    /// JavaScript or TypeScript.
    fn is_script(self) -> bool {
        matches!(self, Self::Script | Self::TypeScript)
    }

    /// What starts a comment that goes on to the end of the line.
    pub(crate) fn line_comment(self) -> &'static [u8] {
        match self {
            Self::Rust | Self::Script | Self::TypeScript | Self::Json => b"//",
            Self::Python | Self::Shell | Self::Toml => b"#",
        }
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
        if place.last == 0 {
            place.indent = text
                .iter()
                .position(|byte| !matches!(byte, b' ' | b'\t'))
                .unwrap_or(text.len());
        }
        let mut lexer = Lexer {
            language: self,
            text,
            below,
            at: 0,
            end: length.min(text.len()),
            place: *place,
            out,
        };
        lexer.read();
        let read = lexer.at;
        *place = lexer.place;
        if let Some(last) = text[..read].last() {
            place.last = *last;
        }
        read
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
    /// The byte before, 0 at the start of a line.
    last: u8,
    /// How far the line is indented.
    indent: usize,
    /// Only words that can stand before a definition have come so far.
    fresh: bool,
    before: Before,
    /// The word before says that a name follows, and of what.
    defining: Option<Kind>,
    /// The here-documents that start on the next line, each 0 for none.
    documents: [u32; 2],
}

impl Place {
    /// The start of a line.
    pub fn start(state: State) -> Self {
        Self {
            state,
            last: 0,
            indent: 0,
            fresh: true,
            before: Before::Nothing,
            defining: None,
            documents: [0; 2],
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

struct Lexer<'a, S> {
    language: Language,
    text: &'a [u8],
    /// What follows after this line.
    below: &'a [u8],
    at: usize,
    /// Where to stop, between two tokens or inside a string or comment.
    end: usize,
    place: Place,
    out: &'a mut S,
}

fn starts_word(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$') || byte >= 0x80
}

fn in_word(byte: u8) -> bool {
    starts_word(byte) || byte.is_ascii_digit()
}

fn blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r')
}

/// Whether a byte belongs to a name in a tag, as in `aria-label` or `Menu.Item`.
fn in_tag_name(byte: u8) -> bool {
    in_word(byte) || matches!(byte, b'-' | b'.' | b':')
}

/// FNV-1a, cut to the bits a here-document has for its word, and never 0.
fn hash(word: &[u8]) -> u32 {
    let full = word.iter().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    });
    (full >> 22 ^ full) & WORD | 1
}

impl<S: Sink> Lexer<'_, S> {
    fn read(&mut self) {
        // An element that was never closed ends at the next statement.
        if self.place.last == 0 && self.place.state.in_element() && words::statement(self.text) {
            self.place.state = State::default();
        }
        if self.place.state.mode() != Mode::Code {
            self.inside(0);
        } else if self.place.last == 0 && self.text.starts_with(b"#!/") {
            self.comment_line();
        }
        while self.at < self.end {
            if self.place.state.mode() == Mode::Code {
                self.token();
            } else {
                self.inside(self.at);
            }
        }
        if self.at == self.text.len() {
            self.line_ends();
        }
    }

    fn line_ends(&mut self) {
        if self.place.state.mode() == Mode::Remark {
            self.ended();
        }
        // The code in an f-string is not followed over a line's end: a bracket
        // someone has yet to close would turn all below it inside out.
        while self.language == Language::Python
            && self.place.state.mode() == Mode::Code
            && self.place.state.brackets() > 0
        {
            self.place.state = self.place.state.leave();
            if self.place.state.argument() & TRIPLE == 0 {
                self.ended();
            }
        }
        let [first, second] = self.place.documents;
        if first != 0 && self.place.state.mode() == Mode::Code {
            let state = self.place.state.with(Mode::Heredoc, 0, first);
            self.place.state = state.with_waiting(second);
        }
    }

    /// The byte before `at`, 0 at the start of the line.
    fn behind(&self, at: usize) -> u8 {
        match at {
            0 => self.place.last,
            at => self.text[at - 1],
        }
    }

    fn peek(&self, ahead: usize) -> u8 {
        self.text.get(self.at + ahead).copied().unwrap_or(0)
    }

    /// What is left of this piece.
    fn rest(&self) -> &[u8] {
        self.text.get(self.at..self.end).unwrap_or_default()
    }

    /// What follows on this line, as far as it is looked at.
    fn ahead(&self) -> &[u8] {
        &self.text[self.at..self.text.len().min(self.at + AHEAD)]
    }

    /// The same, and what follows below.
    fn onward(&self) -> Vec<u8> {
        let mut onward = self.ahead().to_vec();
        if self.at + onward.len() == self.text.len() {
            onward.push(b'\n');
            let room = AHEAD.saturating_sub(onward.len()).min(self.below.len());
            onward.extend_from_slice(&self.below[..room]);
        }
        onward
    }

    /// To the end of this piece, unless an escape reached over it, and of the
    /// character there.
    fn stop(&mut self) {
        self.at = self.run(self.at.max(self.end), |byte| byte & 0xc0 == 0x80);
    }

    /// The first byte from `at` that is not blank, or 0.
    fn next_after(&self, at: usize) -> u8 {
        let rest = self.text.get(at..).unwrap_or_default();
        rest.iter().copied().find(|b| !blank(*b)).unwrap_or(0)
    }

    /// The end of the run of bytes from `at` that `belongs` accepts.
    fn run(&self, at: usize, belongs: impl Fn(u8) -> bool) -> usize {
        let rest = self.text.get(at..).unwrap_or_default();
        at + rest
            .iter()
            .position(|byte| !belongs(*byte))
            .unwrap_or(rest.len())
    }

    fn emit(&mut self, from: usize, class: Class) {
        if from < self.at {
            self.out.span(from..self.at, class);
        }
    }

    /// Start a string or comment whose first `opener` bytes are here.
    fn open(&mut self, mode: Mode, flags: u128, argument: u32, opener: usize) {
        let from = self.at;
        self.at = (self.at + opener).min(self.text.len());
        self.place.state = self.place.state.with(mode, flags, argument);
        self.place.defining = None;
        self.place.fresh = false;
        self.inside(from);
    }

    /// Go on in what is not code and began at `from`, to its end, to code in
    /// it or to the line's end.
    fn inside(&mut self, from: usize) {
        self.place.before = Before::Value;
        match self.place.state.mode() {
            Mode::Code => {}
            Mode::Comment => self.comment(from),
            Mode::Quote => self.quote(from),
            Mode::Raw => self.raw(from),
            Mode::Triple => self.triple(from),
            Mode::Holes => self.holes(from),
            Mode::Heredoc => self.here(from),
            Mode::Remark => {
                self.stop();
                self.emit(from, Class::Comment);
            }
            Mode::Text => self.between_tags(),
            Mode::Tag => self.tag(),
        }
    }

    fn ended(&mut self) {
        self.place.state = self.place.state.ended();
    }

    /// Into the code after the bracket that ends `length` bytes from here.
    /// False where too many frames are open.
    fn enter(&mut self, length: usize) -> bool {
        let Some(state) = self.place.state.enter(1) else {
            return false;
        };
        let from = self.at;
        self.at += length;
        self.emit(from, Class::Punctuation);
        self.place.state = state;
        self.place.before = Before::Operator;
        self.place.fresh = false;
        self.place.defining = None;
        true
    }

    fn comment(&mut self, from: usize) {
        let nested = self.language == Language::Rust;
        let mut depth = self.place.state.argument();
        while let Some(found) = memchr::memchr2(b'*', b'/', self.rest()) {
            self.at += found;
            match (self.peek(0), self.peek(1)) {
                (b'*', b'/') => {
                    self.at += 2;
                    depth -= 1;
                    if depth == 0 {
                        self.ended();
                        return self.emit(from, Class::Comment);
                    }
                }
                (b'/', b'*') if nested => {
                    self.at += 2;
                    depth += 1;
                }
                _ => self.at += 1,
            }
        }
        self.stop();
        self.place.state = self.place.state.with(Mode::Comment, 0, depth);
        self.emit(from, Class::Comment);
    }

    /// Past `quote` and true, or to the end of the line. `goes_on` says
    /// whether the line ended in a backslash.
    fn past(&mut self, quote: u8, literal: bool, goes_on: &mut bool) -> bool {
        loop {
            let found = if literal {
                memchr::memchr(quote, self.rest())
            } else {
                memchr::memchr2(quote, b'\\', self.rest())
            };
            let Some(found) = found else {
                self.stop();
                return false;
            };
            self.at += found + 1;
            if self.text[self.at - 1] == quote {
                return true;
            }
            *goes_on = matches!(self.text[self.at..], [] | [b'\r']);
            self.at = (self.at + 1).min(self.text.len());
        }
    }

    fn quote(&mut self, from: usize) {
        let state = self.place.state;
        let mut goes_on = false;
        let closed = self.past(state.argument() as u8, state.is(LITERAL), &mut goes_on);
        let ends = self.at == self.text.len() && !goes_on && !state.is(MULTILINE);
        if closed || ends {
            self.ended();
        }
        let class = if closed && self.key_ends() {
            Class::Keyword
        } else {
            Class::String
        };
        self.emit(from, class);
    }

    /// Whether what ends here is a key of JSON or TOML.
    fn key_ends(&self) -> bool {
        match self.language {
            Language::Json => match self.next_after(self.at) {
                0 => self.below.trim_ascii_start().starts_with(b":"),
                next => next == b':',
            },
            Language::Toml => self.next_after(self.at) == b'=',
            _ => false,
        }
    }

    fn raw(&mut self, from: usize) {
        let hashes = self.place.state.argument() as usize;
        while let Some(found) = memchr::memchr(b'"', self.rest()) {
            self.at += found + 1;
            let end = self.run(self.at, |byte| byte == b'#');
            if end - self.at >= hashes {
                self.at += hashes;
                self.ended();
                return self.emit(from, Class::String);
            }
        }
        self.stop();
        self.emit(from, Class::String);
    }

    fn triple(&mut self, from: usize) {
        let quote = self.place.state.argument() as u8;
        let literal = self.place.state.is(LITERAL);
        while self.past(quote, literal, &mut false) {
            if self.peek(0) == quote && self.peek(1) == quote {
                self.at += 2;
                self.ended();
                break;
            }
        }
        self.emit(from, Class::String);
    }

    /// Go on in a string with code in it: `${…}` in a template, `$(…)` in a
    /// shell's string, `{…}` in an f-string.
    fn holes(&mut self, mut from: usize) {
        let argument = self.place.state.argument();
        let triple = argument & TRIPLE != 0;
        let (quote, opener, bracket) = match self.language {
            Language::Shell => (b'"', b'$', b'('),
            Language::Python if argument & APOSTROPHE != 0 => (b'\'', b'{', 0),
            Language::Python => (b'"', b'{', 0),
            _ => (b'`', b'$', b'{'),
        };
        let mut goes_on = self.language != Language::Python || triple;
        while let Some(found) = memchr::memchr3(quote, b'\\', opener, self.rest()) {
            self.at += found;
            let byte = self.peek(0);
            let mut length = 1;
            if byte == quote {
                if !triple || (self.peek(1) == quote && self.peek(2) == quote) {
                    self.at += if triple { 3 } else { 1 };
                    self.ended();
                    return self.emit(from, Class::String);
                }
            } else if byte == b'\\' {
                length = 2;
                goes_on |= matches!(self.text[self.at + 1..], [] | [b'\r']);
            } else if bracket == 0 && self.peek(1) == opener {
                length = 2;
            } else if bracket == 0 || self.peek(1) == bracket {
                self.emit(from, Class::String);
                from = self.at;
                if self.enter(if bracket == 0 { 1 } else { 2 }) {
                    return;
                }
            } else if self.variable_in_string(&mut from) {
                continue;
            }
            self.at = (self.at + length).min(self.text.len());
        }
        self.stop();
        self.emit(from, Class::String);
        if self.at == self.text.len() && !goes_on {
            self.ended();
        }
    }

    /// The end of the shell variable that starts with the `$` here.
    fn variable(&self) -> Option<usize> {
        if self.language != Language::Shell {
            return None;
        }
        match self.peek(1) {
            b'{' => matching(&self.ahead()[1..], b'{', b'}').map(|end| self.at + 1 + end),
            b'0'..=b'9' | b'?' | b'#' | b'@' | b'*' | b'!' | b'-' | b'$' => Some(self.at + 2),
            next if starts_word(next) => {
                Some(self.run(self.at + 1, |byte| in_word(byte) && byte != b'$'))
            }
            _ => None,
        }
    }

    /// Colour the variable here in a string that goes back to `from`.
    fn variable_in_string(&mut self, from: &mut usize) -> bool {
        let Some(end) = self.variable() else {
            return false;
        };
        self.emit(*from, Class::String);
        *from = end;
        let start = std::mem::replace(&mut self.at, end);
        self.emit(start, Class::Type);
        true
    }

    fn here(&mut self, mut from: usize) {
        let document = self.place.state.argument();
        // Only a whole line can end it, so later pieces of one do not look.
        let ends = self.place.last == 0 && {
            let mut line = self.text.trim_ascii_end();
            if document & TABBED != 0 {
                line = &line[line.iter().take_while(|byte| **byte == b'\t').count()..];
            }
            hash(line) == document & WORD
        };
        if ends {
            self.stop();
            self.emit(from, Class::String);
            match self.place.state.waiting() {
                0 => self.ended(),
                next => {
                    let state = self.place.state.with(Mode::Heredoc, 0, next);
                    self.place.state = state.with_waiting(0);
                }
            }
            return;
        }
        while document & AS_IT_IS == 0
            && let Some(found) = memchr::memchr2(b'\\', b'$', self.rest())
        {
            self.at += found;
            if self.peek(0) == b'\\' {
                self.at = (self.at + 2).min(self.text.len());
            } else if !self.variable_in_string(&mut from) {
                self.at += 1;
            }
        }
        self.stop();
        self.emit(from, Class::String);
    }

    /// Whether an element starts at the `<` here, and not a comparison or the
    /// parameters of a type.
    fn element_starts(&self) -> bool {
        let ahead = self.ahead();
        let first = self.peek(1);
        if matches!(self.place.before, Before::Value | Before::Dot)
            || !(first == b'>' || starts_word(first))
        {
            return false;
        }
        let name = ahead[1..].iter().take_while(|b| in_tag_name(**b)).count();
        let rest = &ahead[1 + name..];
        let generic = rest.starts_with(b">(") && memchr::memmem::find(rest, b"</").is_none();
        let after = rest.trim_ascii_start();
        // `<const T,>(…)` too.
        let constant = &ahead[1..1 + name] == b"const";
        !(generic || constant || after.starts_with(b"extends "))
            && !matches!(after.first(), Some(b',' | b'='))
    }

    /// Go on in the text of an element, to the next tag or code in it.
    fn between_tags(&mut self) {
        while let Some(found) = memchr::memchr2(b'<', b'{', self.rest()) {
            self.at += found;
            let next = self.peek(1);
            if self.peek(0) == b'{' {
                if self.enter(1) {
                    return;
                }
            } else if starts_word(next) || matches!(next, b'/' | b'>') {
                return self.tag_starts(self.place.state.argument());
            }
            self.at += 1;
        }
        self.stop();
    }

    /// The start of a tag, up to its attributes, inside `depth` elements.
    fn tag_starts(&mut self, depth: u32) {
        let from = self.at;
        let closing = self.peek(1) == b'/';
        self.at += 1 + usize::from(closing);
        self.emit(from, Class::Punctuation);
        let argument = depth | if closing { CLOSING } else { 0 };
        self.place.state = self.place.state.with(Mode::Tag, 0, argument);
        self.place.fresh = false;
        self.place.defining = None;
        let name = self.at;
        self.at = self.run(name, in_tag_name);
        if self.text[name..self.at]
            .first()
            .is_some_and(u8::is_ascii_uppercase)
        {
            self.emit(name, Class::Type);
        }
        if self.peek(0) != b'<' {
            return;
        }
        let types = matching(self.ahead(), b'<', b'>').map_or(self.at, |end| self.at + end);
        while self.at < types {
            let from = self.at;
            if starts_word(self.peek(0)) {
                self.word();
            } else {
                self.at += 1;
                if !blank(self.text[from]) {
                    self.emit(from, Class::Punctuation);
                }
            }
        }
    }

    /// Go on in a tag, to its end or to a string, comment or code in it.
    fn tag(&mut self) {
        let argument = self.place.state.argument();
        let depth = argument & DEEPEST;
        while self.at < self.end {
            let from = self.at;
            let byte = self.peek(0);
            let next = self.peek(1);
            if blank(byte) {
                self.at += 1;
                continue;
            }
            if starts_word(byte) {
                self.at = self.run(from, in_tag_name);
                continue;
            }
            if byte == b'{' && self.enter(1) {
                return;
            }
            let remark = byte == b'/' && matches!(next, b'/' | b'*');
            if (remark || matches!(byte, b'"' | b'\''))
                && let Some(state) = self.place.state.enter(0)
            {
                self.place.state = state;
                if !(remark && self.slashes()) {
                    self.open(Mode::Quote, MULTILINE | LITERAL, byte.into(), 1);
                }
                return;
            }
            let empty = byte == b'/' && next == b'>';
            self.at += if empty { 2 } else { 1 };
            self.emit(from, Class::Punctuation);
            if empty {
                return self.tag_ended(depth);
            } else if byte == b'>' && argument & CLOSING != 0 {
                return self.tag_ended(depth.saturating_sub(1));
            } else if byte == b'>' {
                return self.tag_ended(depth + 1);
            }
        }
    }

    /// Into the text of `depth` elements, or back to the code around them.
    fn tag_ended(&mut self, depth: u32) {
        let mode = if depth == 0 { Mode::Code } else { Mode::Text };
        self.place.state = self.place.state.with(mode, 0, depth.min(DEEPEST));
    }

    fn token(&mut self) {
        let byte = self.text[self.at];
        if blank(byte) {
            self.at += 1;
            return;
        }
        let special = match self.language {
            Language::Rust => self.rust(byte),
            Language::Script | Language::TypeScript => self.script(byte),
            Language::Python => self.python(byte),
            Language::Shell => self.shell(byte),
            Language::Json => self.json(byte),
            Language::Toml => self.toml(byte),
        };
        if special {
        } else if byte.is_ascii_digit() {
            self.number();
        } else if starts_word(byte) {
            self.word();
        } else {
            self.punctuation(byte);
        }
    }

    fn rust(&mut self, byte: u8) -> bool {
        match byte {
            b'/' => return self.slashes(),
            b'"' => self.open(Mode::Quote, MULTILINE, b'"'.into(), 1),
            b'\'' => self.apostrophe(0),
            b'b' if self.peek(1) == b'\'' => self.apostrophe(1),
            b'b' | b'c' if self.peek(1) == b'"' => {
                self.open(Mode::Quote, MULTILINE, b'"'.into(), 2)
            }
            b'b' | b'c' | b'r' => {
                let r = usize::from(byte != b'r');
                if self.peek(r) != b'r' {
                    return false;
                }
                let first = self.at + r + 1;
                let end = self.run(first, |byte| byte == b'#');
                if self.text.get(end) == Some(&b'"') {
                    let hashes = end - first;
                    self.open(Mode::Raw, 0, hashes as u32, r + 1 + hashes + 1);
                } else if byte == b'r' && hashes_name(&self.text[first..]) {
                    let from = self.at;
                    self.at = self.run(first + 1, in_word);
                    self.named(from);
                } else {
                    return false;
                }
            }
            b'#' if self.peek(1) == b'[' || (self.peek(1) == b'!' && self.peek(2) == b'[') => {
                self.attribute();
            }
            _ => return false,
        }
        true
    }

    /// An attribute, to its end or to the first string or comment in it.
    fn attribute(&mut self) {
        let from = self.at;
        self.at += if self.peek(1) == b'!' { 3 } else { 2 };
        let mut depth = 1;
        while depth > 0 && self.at < self.text.len() {
            match self.text[self.at] {
                b'"' | b'\'' | b'/' => break,
                b'[' => depth += 1,
                b']' => depth -= 1,
                _ => {}
            }
            self.at += 1;
        }
        if self.peek(0) == b'"' {
            // The string starts with what stands before its quote.
            while matches!(self.text[self.at - 1], b'#' | b'r' | b'b' | b'c') {
                self.at -= 1;
            }
        }
        self.emit(from, Class::Punctuation);
    }

    /// A character, or a lifetime. `prefix` bytes stand before the quote.
    fn apostrophe(&mut self, prefix: usize) {
        let from = self.at;
        self.at += prefix;
        let first = self.peek(1);
        let end = if first == b'\\' {
            memchr::memchr(b'\'', self.text.get(self.at + 3..).unwrap_or_default())
                .map(|found| self.at + 4 + found)
        } else {
            let length = match first {
                0xf0.. => 4,
                0xe0.. => 3,
                0xc0.. => 2,
                _ => 1,
            };
            (self.peek(1 + length) == b'\'').then_some(self.at + 2 + length)
        };
        let class = if let Some(end) = end {
            self.at = end;
            Class::String
        } else if starts_word(first) {
            self.at = self.run(self.at + 1, in_word);
            Class::Type
        } else {
            self.at += 1;
            Class::Punctuation
        };
        self.emit(from, class);
        self.place.before = Before::Value;
    }

    /// A comment that starts with a slash.
    fn slashes(&mut self) -> bool {
        match self.peek(1) {
            b'/' => self.comment_line(),
            b'*' => {
                // A comment says nothing about the token around it.
                let (fresh, before, defining) =
                    (self.place.fresh, self.place.before, self.place.defining);
                self.open(Mode::Comment, 0, 1, 2);
                (self.place.fresh, self.place.before, self.place.defining) =
                    (fresh, before, defining);
            }
            _ => return false,
        }
        true
    }

    fn comment_line(&mut self) {
        let from = self.at;
        self.place.state = self.place.state.with(Mode::Remark, 0, 0);
        self.inside(from);
    }

    fn script(&mut self, byte: u8) -> bool {
        match byte {
            b'/' => return self.slashes() || self.expression(),
            b'`' => self.open(Mode::Holes, 0, 0, 1),
            b'"' | b'\'' => self.open(Mode::Quote, 0, byte.into(), 1),
            b'@' if starts_word(self.peek(1)) => self.decorator(),
            b'<' if self.language == Language::Script && self.element_starts() => {
                self.tag_starts(0);
            }
            b'#' if starts_word(self.peek(1)) => {
                let from = self.at;
                self.at = self.run(from + 1, in_word);
                self.named(from);
            }
            _ => return false,
        }
        true
    }

    /// A regular expression, where one can stand and one ends on this line.
    fn expression(&mut self) -> bool {
        let first = self.place.before == Before::Nothing;
        if matches!(self.place.before, Before::Value | Before::Dot)
            || (first && blank(self.peek(1)))
        {
            return false;
        }
        let ahead = self.ahead();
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
        let from = self.at;
        self.at = self.run(from + end + 1, |byte| byte.is_ascii_alphabetic());
        self.emit(from, Class::String);
        self.place.before = Before::Value;
        self.place.fresh = false;
        true
    }

    fn decorator(&mut self) {
        let from = self.at;
        self.at = self.run(from + 1, |byte| in_word(byte) || byte == b'.');
        self.emit(from, Class::Function);
        self.place.before = Before::Value;
    }

    fn python(&mut self, byte: u8) -> bool {
        let prefix = self.run(self.at, |byte| {
            matches!(byte.to_ascii_lowercase(), b'b' | b'f' | b'r' | b't' | b'u')
        }) - self.at;
        let quote = self.peek(prefix);
        if prefix <= 2 && matches!(quote, b'"' | b'\'') {
            let triple = self.peek(prefix + 1) == quote && self.peek(prefix + 2) == quote;
            let letters = &self.text[self.at..self.at + prefix];
            if letters
                .iter()
                .any(|b| matches!(b, b'f' | b'F' | b't' | b'T'))
            {
                let single = if quote == b'"' { 0 } else { APOSTROPHE };
                let (three, quotes) = if triple { (TRIPLE, 3) } else { (0, 1) };
                self.open(Mode::Holes, 0, single | three, prefix + quotes);
            } else if triple {
                self.open(Mode::Triple, 0, quote.into(), prefix + 3);
            } else {
                self.open(Mode::Quote, 0, quote.into(), prefix + 1);
            }
            return true;
        }
        match byte {
            b'#' => self.comment_line(),
            b'@' if self.place.fresh && starts_word(self.peek(1)) => self.decorator(),
            _ => return false,
        }
        true
    }

    fn shell(&mut self, byte: u8) -> bool {
        let from = self.at;
        let starts = matches!(
            self.behind(from),
            0 | b' ' | b'\t' | b';' | b'&' | b'|' | b'(' | b')' | b'{' | b'!' | b'`'
        );
        match byte {
            b'#' if starts => self.comment_line(),
            b'\'' => self.open(Mode::Quote, MULTILINE | LITERAL, byte.into(), 1),
            b'"' => self.open(Mode::Holes, 0, 0, 1),
            b'\\' => self.at = (from + 2).min(self.text.len()),
            b'$' if self.peek(1) == b'\'' => self.open(Mode::Quote, MULTILINE, b'\''.into(), 2),
            b'$' => {
                let Some(end) = self.variable() else {
                    self.punctuation(byte);
                    return true;
                };
                self.at = end;
                self.emit(from, Class::Type);
                self.place.fresh = false;
            }
            b'<' if self.peek(1) == b'<' && self.peek(2) != b'<' => {
                self.at += 2;
                self.here_document(from);
                self.emit(from, Class::Punctuation);
            }
            b'<' if self.peek(1) == b'<' => {
                self.at += 3;
                self.emit(from, Class::Punctuation);
            }
            _ if in_word(byte) || matches!(byte, b'-' | b'.' | b'/' | b'~' | b'%' | b'+') => {
                self.at = self.run(from, |byte| {
                    in_word(byte) && byte != b'$'
                        || matches!(byte, b'-' | b'.' | b'/' | b'~' | b'%' | b'+' | b':' | b'@')
                });
                self.command_word(from, starts);
            }
            _ => return false,
        }
        true
    }

    /// Remember the word after `<<` that ends a here-document. A shift in
    /// arithmetic looks alike.
    fn here_document(&mut self, from: usize) {
        if self.text[..from].windows(2).any(|pair| pair == b"((") {
            return;
        }
        let tabbed = self.peek(0) == b'-';
        self.at += usize::from(tabbed);
        let mut word = self.run(self.at, blank);
        let quote = self.text.get(word).copied().unwrap_or(0);
        let end = match quote {
            b'\'' | b'"' => {
                word += 1;
                self.run(word, |byte| byte != quote)
            }
            _ => {
                word += usize::from(quote == b'\\');
                self.run(word, |byte| in_word(byte) || matches!(byte, b'-' | b'.'))
            }
        };
        let quoted = matches!(quote, b'\'' | b'"' | b'\\');
        let shift = quote.is_ascii_digit() || self.text[end..].starts_with(b"))");
        if word == end || (shift && !quoted) {
            return;
        }
        let document = hash(&self.text[word..end])
            | if tabbed { TABBED } else { 0 }
            | if quoted { AS_IT_IS } else { 0 };
        if let Some(free) = self.place.documents.iter_mut().find(|known| **known == 0) {
            *free = document;
        }
    }

    fn command_word(&mut self, from: usize, starts: bool) {
        let word = &self.text[from..self.at];
        let keyword = starts
            && words::keywords(Language::Shell)
                .binary_search(&word)
                .is_ok();
        if keyword {
            self.place.defining = words::defines(Language::Shell, word);
            return self.emit(from, Class::Keyword);
        }
        let defines = self.place.fresh && self.ahead().trim_ascii_start().starts_with(b"()");
        if self.place.defining.take().is_some() || defines {
            self.out
                .name(from..self.at, Kind::Function, self.place.indent);
            self.emit(from, Class::Function);
        } else if word.iter().all(u8::is_ascii_digit) {
            self.emit(from, Class::Number);
        }
        self.place.fresh = false;
    }

    fn json(&mut self, byte: u8) -> bool {
        match byte {
            b'"' | b'\'' => self.open(Mode::Quote, 0, byte.into(), 1),
            b'/' => return self.slashes(),
            b'-' if self.peek(1).is_ascii_digit() => self.number(),
            _ => return false,
        }
        true
    }

    fn toml(&mut self, byte: u8) -> bool {
        let from = self.at;
        match byte {
            b'#' => self.comment_line(),
            b'"' | b'\'' => {
                let flags = if byte == b'"' { 0 } else { LITERAL };
                if self.peek(1) == byte && self.peek(2) == byte {
                    self.open(Mode::Triple, flags, byte.into(), 3);
                } else {
                    self.open(Mode::Quote, flags, byte.into(), 1);
                }
            }
            // Inside a list, only what stands at the left is a heading: the
            // list was never closed.
            b'[' if self.place.fresh
                && (self.place.state.brackets() == 0 || self.place.indent == 0) =>
            {
                let Some(name) = table(self.ahead()) else {
                    return false;
                };
                self.place.fresh = false;
                self.place.state = State::default();
                let double = usize::from(self.peek(1) == b'[');
                let name = from + name.start..from + name.end;
                self.at = name.end + 1 + double;
                self.out.name(name, Kind::Section, self.place.indent);
                self.emit(from, Class::Type);
            }
            _ if in_word(byte) || matches!(byte, b'-' | b'+') => {
                self.at = self.run(from, |byte| {
                    in_word(byte) || matches!(byte, b'-' | b'.' | b'+' | b':')
                });
                let word = &self.text[from..self.at];
                if self.key_ends() || words::keywords(Language::Toml).binary_search(&word).is_ok() {
                    self.emit(from, Class::Keyword);
                } else if byte.is_ascii_digit() || matches!(byte, b'-' | b'+') {
                    self.emit(from, Class::Number);
                }
                self.place.fresh = false;
            }
            _ => return false,
        }
        true
    }

    fn number(&mut self) {
        let from = self.at;
        let hex = self.peek(0) == b'0' && matches!(self.peek(1), b'x' | b'X');
        self.at += 1;
        loop {
            let byte = self.peek(0);
            let power = !hex && matches!(self.text[self.at - 1], b'e' | b'E');
            if !(byte.is_ascii_alphanumeric()
                || byte == b'_'
                || (byte == b'.' && self.peek(1).is_ascii_digit())
                || (power && matches!(byte, b'+' | b'-') && self.peek(1).is_ascii_digit()))
            {
                break;
            }
            self.at += 1;
        }
        self.emit(from, Class::Number);
        self.place.before = Before::Value;
        self.place.defining = None;
        self.place.fresh = false;
    }

    fn punctuation(&mut self, byte: u8) {
        self.at += 1;
        self.emit(self.at - 1, Class::Punctuation);
        // `pub(crate) const` is still at its start, and so is `*rows() {`.
        let script = self.language.is_script();
        let rust = self.language == Language::Rust;
        if !(script && byte == b'*' || rust && matches!(byte, b'(' | b')')) {
            self.place.fresh = false;
        }
        // `function*` still has its name to come.
        if byte != b'*' {
            self.place.defining = None;
        }
        self.place.before = match byte {
            b')' | b']' | b'}' => Before::Value,
            b'.' => Before::Dot,
            _ => Before::Operator,
        };
        let (opens, closes) = match self.language {
            Language::Shell => (byte == b'(', byte == b')'),
            Language::Toml => (byte == b'[', byte == b']'),
            Language::Python => (
                matches!(byte, b'(' | b'[' | b'{'),
                matches!(byte, b')' | b']' | b'}'),
            ),
            _ => (byte == b'{', byte == b'}'),
        };
        let state = self.place.state;
        let brackets = state.brackets();
        // What follows `:` in an f-string's code says how to show it.
        let shows = self.language == Language::Python && byte == b':';
        if brackets == 0 {
            if opens && self.language == Language::Toml {
                self.place.state = state.enter(1).unwrap_or(state);
            }
        } else if opens {
            self.place.state = state.with_brackets(brackets + 1);
        } else if closes && brackets > 1 {
            self.place.state = state.with_brackets(brackets - 1);
        } else if closes || (shows && brackets == 1) {
            self.place.state = state.leave();
            self.inside(self.at);
        }
    }

    fn word(&mut self) {
        let from = self.at;
        self.at = self.run(from, in_word);
        let word = &self.text[from..self.at];
        let next = self.peek(0);
        let property = self.place.before == Before::Dot && word != b"await";
        let keyword = !property
            && !self.method_like_keyword(word)
            && (words::keywords(self.language).binary_search(&word).is_ok()
                || (words::contextual(self.language)
                    .binary_search(&word)
                    .is_ok()
                    && self.another_follows()));
        if keyword {
            return self.keyword(from);
        }
        let rust = self.language == Language::Rust;
        if rust && next == b'!' && self.peek(1) != b'=' {
            let defines = word == b"macro_rules";
            self.at += 1;
            self.emit(from, Class::Function);
            self.place.before = Before::Operator;
            self.place.fresh = false;
            self.place.defining = defines.then_some(Kind::Function);
            return;
        }
        self.named(from);
    }

    /// Whether this is a method with the name of a keyword: `delete(key) {`.
    fn method_like_keyword(&self, word: &[u8]) -> bool {
        self.place.fresh
            && self.language.is_script()
            && matches!(word, b"delete" | b"return" | b"throw")
            && self.peek(0) == b'('
            && method(&self.onward())
    }

    /// Whether the word before is one of those that need another: a blank,
    /// and then a word or value.
    fn another_follows(&self) -> bool {
        let next = self.next_after(self.at);
        (self.language != Language::Python || self.place.fresh)
            && blank(self.peek(0))
            && (in_word(next) || matches!(next, b'{' | b'[' | b'(' | b'"' | b'\'' | b'*' | b'`'))
    }

    fn keyword(&mut self, from: usize) {
        let word = &self.text[from..self.at];
        // `const fn` defines a function, `static mut` still a value.
        if word != b"mut" {
            // Neither `*const u8` and `<const N: usize>` nor `for (const x`
            // define a value.
            let item = match self.language {
                Language::Rust => self.place.fresh,
                _ => self.behind(from) != b'(',
            };
            self.place.defining =
                words::defines(self.language, word).filter(|kind| item || *kind != Kind::Value);
        }
        self.place.before = match word {
            b"this" | b"self" | b"super" | b"true" | b"false" | b"null" | b"undefined" => {
                Before::Value
            }
            _ => Before::Operator,
        };
        let implements = self.place.fresh && self.language == Language::Rust && word == b"impl";
        self.place.fresh = self.place.fresh && words::modifier(self.language, word);
        self.emit(from, Class::Keyword);
        if implements && let Some(range) = implementation(self.ahead()) {
            let range = self.at + range.start..self.at + range.end;
            self.out
                .name(range, Kind::Implementation, self.place.indent);
        }
    }

    /// A word that is no keyword, from `from` to here.
    fn named(&mut self, from: usize) {
        let word = &self.text[from..self.at];
        let arguments = self.arguments();
        let first = word[0];
        let constant = word.len() > 1
            && first.is_ascii_uppercase()
            && word
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_');
        let built_in = self.place.defining.is_none() && self.built_in(from);
        let defined = self.defined(from, arguments, constant);
        if let Some(kind) = defined {
            self.out.name(from..self.at, kind, self.place.indent);
        }
        if defined == Some(Kind::Function) {
            self.emit(from, Class::Function);
        } else if built_in {
            self.emit(from, Class::Type);
        } else if constant {
            self.emit(from, Class::Number);
        } else if first.is_ascii_uppercase() {
            self.emit(from, Class::Type);
        } else if arguments.is_some() {
            self.emit(from, Class::Function);
        }
        self.place.before = Before::Value;
        self.place.fresh = false;
    }

    /// How far from here the arguments of a call begin: at once, or past its
    /// types.
    fn arguments(&self) -> Option<usize> {
        let rest = self.ahead();
        let types = match rest {
            [b'(', ..] => return Some(0),
            [b':', b':', b'<', ..] if self.language == Language::Rust => 2,
            [b'<', ..] if self.language.is_script() => 0,
            _ => return None,
        };
        let end = types + matching(&rest[types..], b'<', b'>')?;
        (rest.get(end) == Some(&b'(')).then_some(end)
    }

    /// Whether the word from `from` to here is a type of the language itself.
    fn built_in(&self, from: usize) -> bool {
        let word = &self.text[from..self.at];
        if self.place.before == Before::Dot
            || words::types(self.language).binary_search(&word).is_err()
        {
            return false;
        }
        match self.language {
            Language::Rust => true,
            // `str(x)` is a call, and `type=x` names an argument.
            Language::Python => !matches!(self.peek(0), b'(' | b'='),
            _ => word[0].is_ascii_uppercase() || self.where_types_stand(from),
        }
    }

    /// Whether the word from `from` to here stands where TypeScript has a type:
    /// `string` and `number` are also names people give to values.
    fn where_types_stand(&self, from: usize) -> bool {
        let line = &self.text[..from];
        let before = line.trim_ascii_end();
        let after = self.ahead();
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

    /// What the word from `from` to here defines. `arguments` is where its
    /// arguments begin, `constant` whether it is all capitals.
    fn defined(&mut self, from: usize, arguments: Option<usize>, constant: bool) -> Option<Kind> {
        let script = self.language.is_script();
        let left = self.place.indent == 0;
        match self.place.defining.take() {
            Some(_) if &self.text[from..self.at] == b"_" => None,
            Some(Kind::Value) if script => {
                if holds_function(&self.onward()) {
                    Some(Kind::Function)
                } else {
                    left.then_some(Kind::Value)
                }
            }
            // `import { type Row }` and `import type Row from` name nothing new.
            Some(Kind::Type) if script => {
                let rest = self.ahead().trim_ascii_start();
                let brought = matches!(rest.first(), Some(b',' | b'}'))
                    || rest.starts_with(b"from ")
                    || rest.starts_with(b"as ");
                (!brought).then_some(Kind::Type)
            }
            // A parameter on a line of its own: `const N: usize,`.
            Some(Kind::Value) if self.ahead().trim_ascii_end().ends_with(b",") => None,
            Some(kind) => Some(kind),
            None if !self.place.fresh => None,
            None if script => arguments
                .is_some_and(|start| method(&self.onward()[start..]))
                .then_some(Kind::Function),
            None if self.language == Language::Python && left && constant => {
                let rest = self.ahead().trim_ascii_start();
                let set = rest.starts_with(b"=") && !rest.starts_with(b"==");
                (set || rest.starts_with(b":")).then_some(Kind::Value)
            }
            None => None,
        }
    }
}

/// Past the bracket that closes the one `text` starts with. The end of an
/// arrow closes nothing.
fn matching(text: &[u8], open: u8, close: u8) -> Option<usize> {
    let mut depth = 0;
    for (at, byte) in text.iter().enumerate() {
        if *byte == open {
            depth += 1;
        } else if *byte == close && !(close == b'>' && matches!(text[at - 1], b'-' | b'=')) {
            depth -= 1;
            if depth == 0 {
                return Some(at + 1);
            }
        }
    }
    None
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

/// Whether this is `#` and a word, as in the raw name `r#type`.
fn hashes_name(rest: &[u8]) -> bool {
    matches!(rest, [b'#', next, ..] if starts_word(*next))
}

/// Whether a body or a type follows the arguments, as in `name(a, b) {`.
fn method(rest: &[u8]) -> bool {
    matching(rest, b'(', b')').is_some_and(|end| {
        let after = rest[end..].iter().find(|byte| !blank(**byte));
        matches!(after, Some(b'{' | b':'))
    })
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

/// The name in a TOML table's heading, unlike a list that starts a line.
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
