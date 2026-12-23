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
    /// JavaScript and TypeScript, with or without JSX.
    Script,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
/// (24), and up to four holes in strings with code in them (8 each, the
/// innermost lowest), such as `${…}` in a template. A hole counts its open
/// brackets from 1. A fifth hole inside the others is coloured as string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State(u64);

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
    /// A string that can hold code: a template, or a shell's double quotes.
    Holes,
    /// A shell's here-document, and a hash of the word that ends it.
    Heredoc,
    /// A comment to the end of the line.
    Remark,
}

/// A string that goes on over the end of a line without a backslash.
const MULTILINE: u64 = 1 << 4;
/// A string in which a backslash means nothing.
const LITERAL: u64 = 1 << 5;
/// A here-document whose last line may be indented with tabs.
const TABBED: u64 = 1 << 6;
const HOLES: u32 = 32;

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
            _ => Mode::Code,
        }
    }

    fn argument(self) -> u32 {
        (self.0 >> 8) as u32 & 0xff_ffff
    }

    fn is(self, flag: u64) -> bool {
        self.0 & flag != 0
    }

    /// The same holes, inside something else.
    fn with(self, mode: Mode, flags: u64, argument: u32) -> Self {
        let holes = self.0 >> HOLES << HOLES;
        Self(holes | u64::from(argument & 0xff_ffff) << 8 | flags | mode as u64)
    }

    /// The open brackets of the innermost hole, counted from 1.
    fn brackets(self) -> u8 {
        (self.0 >> HOLES) as u8
    }

    fn set_brackets(&mut self, count: u8) {
        self.0 = self.0 & !(0xff << HOLES) | u64::from(count) << HOLES;
    }

    /// Into code inside a string, or `None` where four holes are open.
    fn open_hole(self) -> Option<Self> {
        let holes = self.0 >> HOLES;
        (holes >> 24 == 0).then_some(Self((holes << 8 | 1) << HOLES))
    }

    /// Back into the string around the innermost hole.
    fn close_hole(self) -> Self {
        Self(self.0 >> HOLES >> 8 << HOLES).with(Mode::Holes, 0, 0)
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
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => Self::Script,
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

    /// Read one line, without its line feed, that starts in `state`. Returns
    /// the state the next line starts in.
    pub fn line(self, state: State, text: &[u8], out: &mut impl Sink) -> State {
        let mut place = Place::start(state);
        self.piece(&mut place, text, text.len(), out);
        place.state
    }

    /// Read a line from `place` on for `length` bytes, and to the end of the
    /// token there. Returns how many bytes that was, and moves `place` along.
    /// `text` starts at `place`, as do the ranges given to `out`. It goes to
    /// the end of the line, or at least [`AHEAD`] bytes past `length`. Once
    /// the end is reached, `place` holds the state the next line starts in.
    pub fn piece(
        self,
        place: &mut Place,
        text: &[u8],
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

/// How far past a word the rest of its line is looked at, to tell a method
/// from a call or a regular expression from a division. Without an end to
/// this, one line of a megabyte would be searched again for each such word.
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
    /// The here-document that starts on the next line: its flags, and the
    /// hash of the word that ends it.
    heredoc: Option<(u64, u32)>,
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
            heredoc: None,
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

/// FNV-1a, cut to the 24 bits a [`State`] has room for.
fn hash(word: &[u8]) -> u32 {
    let full = word.iter().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    });
    (full >> 24 ^ full) & 0xff_ffff
}

impl<S: Sink> Lexer<'_, S> {
    fn read(&mut self) {
        if self.place.state.mode() != Mode::Code {
            self.inside(0);
            self.place.before = Before::Value;
        } else if self.place.last == 0 && self.text.starts_with(b"#!/") {
            self.comment_line();
        }
        while self.at < self.end {
            self.token();
        }
        if self.at < self.text.len() {
            return;
        }
        if self.place.state.mode() == Mode::Remark {
            self.code();
        }
        if let Some((flags, word)) = self.place.heredoc
            && self.place.state.mode() == Mode::Code
        {
            self.place.state = self.place.state.with(Mode::Heredoc, flags, word);
        }
    }

    /// The byte before this one, 0 at the start of the line.
    fn behind(&self) -> u8 {
        match self.at {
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

    /// To the end of this piece, unless an escape reached over it.
    fn stop(&mut self) {
        self.at = self.at.max(self.end);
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
        self.out.span(from..self.at, class);
    }

    /// Start a string or comment whose first `opener` bytes are here.
    fn open(&mut self, mode: Mode, flags: u64, argument: u32, opener: usize) {
        let from = self.at;
        self.at = (self.at + opener).min(self.text.len());
        self.place.state = self.place.state.with(mode, flags, argument);
        self.place.defining = None;
        self.place.fresh = false;
        self.inside(from);
        self.place.before = Before::Value;
    }

    /// Go on in a string or comment that began at `from`, to its end or the
    /// line's.
    fn inside(&mut self, from: usize) {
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
        }
    }

    fn code(&mut self) {
        self.place.state = self.place.state.with(Mode::Code, 0, 0);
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
                        self.code();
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
            *goes_on = self.at == self.text.len();
            self.at = (self.at + 1).min(self.text.len());
        }
    }

    fn quote(&mut self, from: usize) {
        let state = self.place.state;
        let mut goes_on = false;
        let closed = self.past(state.argument() as u8, state.is(LITERAL), &mut goes_on);
        let ends = self.at == self.text.len() && !goes_on && !state.is(MULTILINE);
        if closed || ends {
            self.code();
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
            Language::Json => self.next_after(self.at) == b':',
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
                self.code();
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
                self.code();
                break;
            }
        }
        self.emit(from, Class::String);
    }

    /// The quote around a string with holes, and the bracket after the `$` of
    /// one, with the one that closes it.
    fn hole(&self) -> (u8, u8, u8) {
        match self.language {
            Language::Shell => (b'"', b'(', b')'),
            _ => (b'`', b'{', b'}'),
        }
    }

    fn holes(&mut self, from: usize) {
        let (quote, bracket, _) = self.hole();
        while let Some(found) = memchr::memchr3(quote, b'\\', b'$', self.rest()) {
            self.at += found;
            let byte = self.peek(0);
            if byte == quote {
                self.at += 1;
                self.code();
                return self.emit(from, Class::String);
            }
            if byte == b'$'
                && self.peek(1) == bracket
                && let Some(state) = self.place.state.open_hole()
            {
                if from < self.at {
                    self.emit(from, Class::String);
                }
                self.place.state = state;
                self.at += 2;
                self.emit(self.at - 2, Class::Punctuation);
                self.place.before = Before::Operator;
                return;
            }
            self.at = (self.at + if byte == b'\\' { 2 } else { 1 }).min(self.text.len());
        }
        self.stop();
        self.emit(from, Class::String);
    }

    fn here(&mut self, from: usize) {
        let mut line = self.text.trim_ascii_end();
        if self.place.state.is(TABBED) {
            line = &line[line.iter().take_while(|byte| **byte == b'\t').count()..];
        }
        if self.place.last == 0 && hash(line) == self.place.state.argument() {
            self.code();
        }
        self.stop();
        self.emit(from, Class::String);
    }

    fn token(&mut self) {
        let byte = self.text[self.at];
        if blank(byte) {
            self.at += 1;
            return;
        }
        let special = match self.language {
            Language::Rust => self.rust(byte),
            Language::Script => self.script(byte),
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
                let mut depth = 0;
                let from = self.at;
                while self.at < self.text.len() {
                    self.at += 1;
                    match self.text[self.at - 1] {
                        b'[' => depth += 1,
                        b']' if depth == 1 => break,
                        b']' => depth -= 1,
                        _ => {}
                    }
                }
                self.emit(from, Class::Punctuation);
            }
            _ => return false,
        }
        true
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
            // Not a string, but an apostrophe in the text of an element.
            b'\'' if in_word(self.behind()) && in_word(self.peek(1)) => {
                self.at += 1;
            }
            b'"' | b'\'' => self.open(Mode::Quote, 0, byte.into(), 1),
            b'@' if starts_word(self.peek(1)) => self.decorator(),
            _ => return false,
        }
        true
    }

    /// A regular expression, where one can stand and one ends on this line.
    fn expression(&mut self) -> bool {
        let first = self.place.before == Before::Nothing;
        if matches!(self.place.before, Before::Value | Before::Dot)
            || (first && blank(self.peek(1)))
            || self.behind() == b'<'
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
            if self.peek(prefix + 1) == quote && self.peek(prefix + 2) == quote {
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
            self.behind(),
            0 | b' ' | b'\t' | b';' | b'&' | b'|' | b'(' | b')' | b'{' | b'!' | b'`'
        );
        match byte {
            b'#' if starts => self.comment_line(),
            b'\'' => self.open(Mode::Quote, MULTILINE | LITERAL, byte.into(), 1),
            b'"' => self.open(Mode::Holes, 0, 0, 1),
            b'\\' => self.at = (from + 2).min(self.text.len()),
            b'$' if self.peek(1) == b'\'' => self.open(Mode::Quote, MULTILINE, b'\''.into(), 2),
            b'$' => {
                let next = self.peek(1);
                self.at = match next {
                    b'{' => memchr::memchr(b'}', &self.text[from..])
                        .map_or(self.text.len(), |found| from + found + 1),
                    b'(' | b'"' | 0 => {
                        self.punctuation(byte);
                        return true;
                    }
                    _ if starts_word(next) && next != b'$' => {
                        self.run(from + 1, |byte| in_word(byte) && byte != b'$')
                    }
                    _ if next.is_ascii_graphic() => from + 2,
                    _ => from + 1,
                };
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
        if word < end {
            let flags = if tabbed { TABBED } else { 0 };
            self.place.heredoc = Some((flags, hash(&self.text[word..end])));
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
        let defines = self.place.fresh && self.ahead().starts_with(b"()");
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
            b'[' if self.place.fresh => {
                self.place.fresh = false;
                let Some(name) = table(self.ahead()) else {
                    return false;
                };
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
        self.place.fresh = false;
        // `function*` still has its name to come.
        if byte != b'*' {
            self.place.defining = None;
        }
        self.place.before = match byte {
            b')' | b']' | b'}' => Before::Value,
            b'.' => Before::Dot,
            _ => Before::Operator,
        };
        let brackets = self.place.state.brackets();
        if brackets == 0 {
            return;
        }
        let (_, open, close) = self.hole();
        if byte == open {
            self.place.state.set_brackets(brackets.saturating_add(1));
        } else if byte == close && brackets > 1 {
            self.place.state.set_brackets(brackets - 1);
        } else if byte == close {
            self.place.state = self.place.state.close_hole();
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
            self.place.defining = words::defines(self.language, word);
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
        let calls = self.peek(0) == b'(';
        let first = word[0];
        let constant = word.len() > 1
            && first.is_ascii_uppercase()
            && word
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_');
        let defined = self.defined(from, calls);
        if let Some(kind) = defined {
            self.out.name(from..self.at, kind, self.place.indent);
        }
        if defined == Some(Kind::Function) {
            self.emit(from, Class::Function);
        } else if constant {
            self.emit(from, Class::Number);
        } else if first.is_ascii_uppercase() {
            self.emit(from, Class::Type);
        } else if calls {
            self.emit(from, Class::Function);
        }
        self.place.before = Before::Value;
        self.place.fresh = false;
    }

    /// What the word from `from` to here defines.
    fn defined(&mut self, from: usize, calls: bool) -> Option<Kind> {
        let script = self.language == Language::Script;
        match self.place.defining.take() {
            Some(Kind::Value) if script => {
                let rest = self.ahead();
                if memchr::memmem::find(rest, b"=>").is_some()
                    || memchr::memmem::find(rest, b"= function").is_some()
                {
                    Some(Kind::Function)
                } else {
                    (self.place.indent == 0).then_some(Kind::Value)
                }
            }
            Some(_) if &self.text[from..self.at] == b"_" => None,
            Some(kind) => Some(kind),
            None => (script && self.place.fresh && calls && method(self.ahead()))
                .then_some(Kind::Function),
        }
    }
}

/// Whether this is `#` and a word, as in the raw name `r#type`.
fn hashes_name(rest: &[u8]) -> bool {
    matches!(rest, [b'#', next, ..] if starts_word(*next))
}

/// Whether arguments end here and a body follows, as in `name(a, b) {`.
fn method(rest: &[u8]) -> bool {
    let mut depth = 0;
    for (at, byte) in rest.iter().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' if depth == 1 => {
                let after = rest[at + 1..].iter().find(|byte| !blank(**byte));
                return matches!(after, Some(b'{' | b':'));
            }
            b')' => depth -= 1,
            _ => {}
        }
    }
    false
}

/// What the rest of a line after `impl` is for: past its own generics, up to
/// its body or bounds.
fn implementation(rest: &[u8]) -> Option<Range<usize>> {
    let mut start = 0;
    if rest.first() == Some(&b'<') {
        let mut depth = 0;
        for (at, byte) in rest.iter().enumerate() {
            match byte {
                b'<' => depth += 1,
                b'>' if rest[at - 1] == b'-' => {}
                b'>' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                start = at + 1;
                break;
            }
        }
        if start == 0 {
            return None;
        }
    }
    let body = memchr::memchr(b'{', rest).unwrap_or(rest.len());
    let bounds = memchr::memmem::find(rest, b" where").unwrap_or(rest.len());
    let named = rest.get(start..body.min(bounds))?;
    let start = start + named.iter().position(|byte| !blank(*byte))?;
    Some(start..start + rest[start..body.min(bounds)].trim_ascii_end().len())
}

/// The name in a TOML table's heading, unlike a list that starts a line.
fn table(rest: &[u8]) -> Option<Range<usize>> {
    let start = if rest.starts_with(b"[[") { 2 } else { 1 };
    let end = memchr::memchr(b']', rest)?;
    let after = rest[end..]
        .iter()
        .find(|byte| !blank(**byte) && **byte != b']');
    let name = rest.get(start..end)?;
    let heading = !name.trim_ascii().is_empty()
        && matches!(after, None | Some(b'#'))
        && memchr::memchr(b',', name).is_none();
    heading.then_some(start..end)
}
