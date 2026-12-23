//! What the lexer says about a place in the text a person types in: its
//! language, and whether it is code.

use std::ops::Range;

use crate::{
    colour::{Class, Kind, Language, Place, Sink},
    coloured::Coloured,
    text::Text,
};

/// The most of a line that is read at a key, in bytes.
pub(crate) const MOST: usize = 8 << 10;

/// The language of a file and the colours of its text, for the commands.
#[derive(Clone, Copy, Debug)]
pub struct Syntax<'a> {
    language: Option<Language>,
    colours: Option<&'a Coloured>,
}

/// What stands before a place in its line.
pub(crate) struct Before {
    /// The place is in no string or comment. False where nobody can tell: in
    /// an unknown language, and too far into a long line.
    pub(crate) in_code: bool,
    /// It is in a comment that has begun in this line, or goes on in it.
    pub(crate) in_comment: bool,
    /// The last character but for blanks, and for comments as far as they are
    /// known.
    pub(crate) last: Option<char>,
}

impl<'a> Syntax<'a> {
    /// Until the colours were read, or without them, every line is taken to
    /// start in code.
    pub fn new(language: Option<Language>, colours: Option<&'a Coloured>) -> Self {
        Self { language, colours }
    }

    /// The language of a line: the file's, or that of the fence around it.
    pub(crate) fn language(self, line: usize) -> Option<Language> {
        self.colours
            .map_or(self.language, |colours| colours.language(line))
    }

    /// Read the line of a byte up to there.
    pub(crate) fn before(self, text: &Text, byte: usize) -> Before {
        let line = text.line_of(byte);
        let start = text.start_of(line);
        let is_near = byte - start <= MOST;
        // Of a longer line only the end is looked at, for the last character.
        let from = if is_near {
            start
        } else {
            text.whole(byte - MOST)
        };
        let before = text.slice(from..byte);
        let mut comments = Comments::default();
        let language = self.language.filter(|_| is_near);
        let in_code = language.is_some_and(|language| {
            let state = self.colours.and_then(|colours| colours.state(line));
            let mut place = Place::start(state.unwrap_or_default());
            // At its end a line ends its strings and comments, so it goes on
            // here: by two, as a backslash takes one along.
            let longer = format!("{before}  ");
            let (longer, length) = (longer.as_bytes(), before.len());
            language.piece(&mut place, longer, b"", length, &mut comments);
            place.state().in_code()
        });
        let comments = comments.0;
        let mut code = before.trim_end();
        for comment in comments.iter().rev() {
            if code.len() > comment.end {
                break;
            }
            code = before[..comment.start].trim_end();
        }
        Before {
            in_code,
            in_comment: !in_code && comments.last().is_some_and(|last| last.end >= before.len()),
            last: code.chars().next_back(),
        }
    }
}

/// Notes where comments are.
#[derive(Default)]
struct Comments(Vec<Range<usize>>);

impl Sink for Comments {
    fn span(&mut self, range: Range<usize>, class: Class) {
        if class == Class::Comment {
            self.0.push(range);
        }
    }

    fn name(&mut self, _: Range<usize>, _: Kind, _: usize) {}
}
