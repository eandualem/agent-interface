//! Reads a line from left to right: strings, comments, numbers, punctuation
//! and what stands in what. What differs from language to language it asks
//! the [`Rules`].

use std::ops::Range;

use super::{
    AHEAD, Before, Class, Kind, Place, Sink,
    languages::Rules,
    state::{APOSTROPHE, LITERAL, MULTILINE, Mode, TRIPLE},
};

pub(super) struct Lexer<'a> {
    pub(super) rules: &'static Rules,
    pub(super) text: &'a [u8],
    /// What follows after this line.
    pub(super) below: &'a [u8],
    pub(super) at: usize,
    /// Where to stop, between two tokens or inside a string or comment.
    pub(super) end: usize,
    pub(super) place: Place,
    pub(super) out: &'a mut dyn Sink,
}

pub(super) fn starts_word(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$') || byte >= 0x80
}

pub(super) fn in_word(byte: u8) -> bool {
    starts_word(byte) || byte.is_ascii_digit()
}

pub(super) fn blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r')
}

/// Whether `text` starts with `sign`. The first byte is looked at alone, as
/// this is asked at most names and signs of a file, and mostly in vain.
pub(super) fn begins(text: &[u8], sign: &[u8]) -> bool {
    text.first() == sign.first() && text.starts_with(sign)
}

/// Past the bracket that closes the one `text` starts with. The end of an
/// arrow closes nothing.
pub(super) fn matching(text: &[u8], open: u8, close: u8) -> Option<usize> {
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

/// Where it is and what is around it.
impl<'a> Lexer<'a> {
    /// The byte before `at`, 0 at the start of the line.
    pub(super) fn behind(&self, at: usize) -> u8 {
        match at {
            0 => self.place.last,
            at => self.text[at - 1],
        }
    }

    pub(super) fn peek(&self, ahead: usize) -> u8 {
        self.text.get(self.at + ahead).copied().unwrap_or(0)
    }

    /// What was read since `from`.
    pub(super) fn since(&self, from: usize) -> &'a [u8] {
        &self.text[from..self.at]
    }

    /// What is left of this piece.
    pub(super) fn rest(&self) -> &'a [u8] {
        self.text.get(self.at..self.end).unwrap_or_default()
    }

    /// What follows on this line, as far as it is looked at, in whole
    /// characters: a name can end where this does.
    pub(super) fn ahead(&self) -> &'a [u8] {
        let mut end = self.text.len().min(self.at + AHEAD);
        while self.text.get(end).is_some_and(|byte| byte & 0xc0 == 0x80) {
            end -= 1;
        }
        &self.text[self.at..end]
    }

    /// The same, and what follows below.
    pub(super) fn onward(&self) -> Vec<u8> {
        let mut onward = self.ahead().to_vec();
        if self.at + onward.len() == self.text.len() {
            onward.push(b'\n');
            let room = AHEAD.saturating_sub(onward.len()).min(self.below.len());
            onward.extend_from_slice(&self.below[..room]);
        }
        onward
    }

    /// The first byte from `at` that is not blank, or 0.
    pub(super) fn next_after(&self, at: usize) -> u8 {
        let rest = self.text.get(at..).unwrap_or_default();
        rest.iter().copied().find(|b| !blank(*b)).unwrap_or(0)
    }

    /// The end of the run of bytes from `at` that `belongs` accepts.
    pub(super) fn run(&self, at: usize, belongs: impl Fn(u8) -> bool) -> usize {
        let rest = self.text.get(at..).unwrap_or_default();
        at + rest
            .iter()
            .position(|byte| !belongs(*byte))
            .unwrap_or(rest.len())
    }

    /// To the end of this piece, unless an escape reached over it, and of the
    /// character there.
    pub(super) fn stop(&mut self) {
        self.at = self.run(self.at.max(self.end), |byte| byte & 0xc0 == 0x80);
    }

    /// Give what was read since `from` a colour.
    pub(super) fn emit(&mut self, from: usize, class: Class) {
        if from < self.at {
            self.out.span(from..self.at, class);
        }
    }

    /// Say that a name is defined here.
    pub(super) fn define(&mut self, name: Range<usize>, kind: Kind) {
        self.out.name(name, kind, self.place.indent);
    }
}

impl Lexer<'_> {
    pub(super) fn read(&mut self) {
        if self.place.last == 0 {
            (self.rules.line_starts)(self);
        }
        if self.place.state.mode() != Mode::Code {
            self.inside(self.at);
        } else if self.place.last == 0
            && self.rules.line_comment.is_some()
            && self.text.starts_with(b"#!/")
        {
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
            if self.place.state.mode() == Mode::Remark {
                self.ended();
            }
            (self.rules.line_ends)(self);
        }
    }

    fn token(&mut self) {
        let byte = self.text[self.at];
        if blank(byte) {
            self.at += 1;
        } else if (self.rules.token)(self, byte) {
        } else if byte.is_ascii_digit() {
            self.number();
        } else if starts_word(byte) {
            self.word();
        } else if !self.comment_starts() {
            self.punctuation(byte);
        }
    }

    /// Start a string or comment whose first `opener` bytes are here.
    pub(super) fn open(&mut self, mode: Mode, flags: u128, argument: u32, opener: usize) {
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
            Mode::Remark => {
                self.stop();
                self.emit(from, Class::Comment);
            }
            Mode::Heredoc | Mode::Text | Mode::Tag => (self.rules.mode)(self, from),
        }
    }

    pub(super) fn ended(&mut self) {
        self.place.state = self.place.state.ended();
    }

    /// Into the code after the bracket that ends `length` bytes from here.
    /// False where too many frames are open.
    pub(super) fn enter(&mut self, length: usize) -> bool {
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

    /// Read a comment, if one starts here.
    pub(super) fn comment_starts(&mut self) -> bool {
        let rest = &self.text[self.at..];
        let line = self.rules.line_comment;
        if line.is_some_and(|sign| begins(rest, sign)) {
            self.comment_line();
            return true;
        }
        let Some((opener, _)) = self.rules.block_comment else {
            return false;
        };
        if !begins(rest, opener) {
            return false;
        }
        // It says nothing about the token around it.
        let (fresh, before, defining) = (self.place.fresh, self.place.before, self.place.defining);
        self.open(Mode::Comment, 0, 1, opener.len());
        (self.place.fresh, self.place.before, self.place.defining) = (fresh, before, defining);
        true
    }

    pub(super) fn comment_line(&mut self) {
        let from = self.at;
        self.place.state = self.place.state.with(Mode::Remark, 0, 0);
        self.inside(from);
    }

    fn comment(&mut self, from: usize) {
        let Some((opener, closer)) = self.rules.block_comment else {
            return self.ended();
        };
        let nested = self.rules.nested_comments;
        let sign = if nested { opener[0] } else { closer[0] };
        let mut depth = self.place.state.argument();
        while let Some(found) = memchr::memchr2(closer[0], sign, self.rest()) {
            self.at += found;
            let rest = &self.text[self.at..];
            if rest.starts_with(closer) {
                self.at += closer.len();
                depth -= 1;
                if depth == 0 {
                    self.ended();
                    return self.emit(from, Class::Comment);
                }
            } else if nested && rest.starts_with(opener) {
                self.at += opener.len();
                depth += 1;
            } else {
                self.at += 1;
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
        let class = if closed && (self.rules.key)(self) {
            Class::Keyword
        } else {
            Class::String
        };
        self.emit(from, class);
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
        let Some(holes) = &self.rules.holes else {
            return self.ended();
        };
        let argument = self.place.state.argument();
        let triple = argument & TRIPLE != 0;
        let quote = if argument & APOSTROPHE != 0 {
            b'\''
        } else {
            holes.quote
        };
        let (opener, bracket) = (holes.opener[0], holes.opener.get(1));
        let mut goes_on = holes.multiline || triple;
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
            } else if bracket.is_none() && self.peek(1) == opener {
                length = 2;
            } else if bracket.is_none_or(|bracket| self.peek(1) == *bracket) {
                self.emit(from, Class::String);
                from = self.at;
                if self.enter(holes.opener.len()) {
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

    /// Colour the variable here in a string that goes back to `from`.
    pub(super) fn variable_in_string(&mut self, from: &mut usize) -> bool {
        let Some(end) = (self.rules.variable)(self) else {
            return false;
        };
        self.emit(*from, Class::String);
        *from = end;
        let start = std::mem::replace(&mut self.at, end);
        self.emit(start, Class::Type);
        true
    }

    pub(super) fn number(&mut self) {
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

    pub(super) fn punctuation(&mut self, byte: u8) {
        self.at += 1;
        self.emit(self.at - 1, Class::Punctuation);
        if !self.rules.signs.contains(&byte) {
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
        let state = self.place.state;
        let brackets = state.brackets();
        if brackets == 0 {
            return;
        }
        let (opens, closes) = self.rules.brackets;
        let format = self.rules.holes.as_ref().and_then(|holes| holes.format);
        if opens.contains(&byte) {
            self.place.state = state.with_brackets(brackets + 1);
        } else if closes.contains(&byte) && brackets > 1 {
            self.place.state = state.with_brackets(brackets - 1);
        } else if closes.contains(&byte) || (brackets == 1 && format == Some(byte)) {
            self.place.state = state.leave();
            self.inside(self.at);
        }
    }
}
