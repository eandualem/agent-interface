//! What a line has to hold to be found, the same for the open file and for all
//! files of a worktree.
//!
//! A text is looked at one line at a time and without the line's ending, so no
//! expression reaches over a line. Only a line feed ends a line, as in Git.

use std::{
    borrow::Cow,
    error::Error,
    fmt,
    ops::{ControlFlow, Range},
};

use regex::{Regex, RegexBuilder};

use crate::Until;

#[cfg(test)]
mod tests;

/// What a person looks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// The text as it was typed.
    pub text: String,
    /// Whether capital and small letters differ.
    pub case: bool,
    /// Only where no letter, digit or `_` stands right beside it.
    pub word: bool,
    /// Whether `text` is a regular expression.
    pub regex: bool,
}

/// Why a query cannot be looked for, in a few words for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong(String);

impl fmt::Display for Wrong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for Wrong {}

impl Wrong {
    fn of(error: regex::Error) -> Self {
        Self(match error {
            // The expression is drawn first, over several lines. What is wrong
            // with it stands in the last one.
            regex::Error::Syntax(drawn) => {
                let last = drawn.lines().next_back().unwrap_or_default();
                last.strip_prefix("error: ").unwrap_or(last).to_owned()
            }
            regex::Error::CompiledTooBig(_) => "this is too large to look for".to_owned(),
            other => other.to_string(),
        })
    }
}

/// A line that holds what was looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line<'a> {
    /// Which line of the text, counted from 0.
    pub number: usize,
    /// The byte of the text it starts at.
    pub start: usize,
    /// The line without its ending.
    pub text: &'a str,
    /// The bytes of `text` that were found, in order and apart. Never empty.
    pub marks: &'a [Range<usize>],
}

/// A line without its ending.
fn without_ending(whole: &str) -> &str {
    match whole.strip_suffix('\n') {
        Some(text) => text.strip_suffix('\r').unwrap_or(text),
        None => whole,
    }
}

/// Finds the lines that hold what a [`Query`] asks for. Threads that look at
/// the same time each take a copy, so that none waits for another.
#[derive(Clone, Debug)]
pub struct Matcher {
    regex: Regex,
}

impl Matcher {
    /// Get ready to look for `query`. An empty text is found nowhere.
    pub fn new(query: &Query) -> Result<Self, Wrong> {
        let build = |pattern: &str| {
            RegexBuilder::new(pattern)
                .case_insensitive(!query.case)
                .build()
                .map_err(Wrong::of)
        };
        let text = if query.regex {
            Cow::Borrowed(query.text.as_str())
        } else {
            Cow::Owned(regex::escape(&query.text))
        };
        // On its own also for a word: `a)(b` would be right inside the group.
        let mut regex = build(&text)?;
        if query.word {
            regex = build(&format!(r"\b{{start-half}}(?:{text})\b{{end-half}}"))?;
        }
        Ok(Self { regex })
    }

    /// Give each line of a text that holds something to `each`, until that
    /// breaks off. The text comes in pieces, cut anywhere between two
    /// characters. A line is looked at up to its first `most` marks.
    ///
    /// It ends once `until` has passed, also inside a line, which is then not
    /// given. That is looked at before each piece and after each find, an empty
    /// one too, since an expression can read to the end of the line for each.
    /// Only one find alone cannot be broken off.
    pub fn lines<'a>(
        &self,
        chunks: impl Iterator<Item = &'a str>,
        most: usize,
        until: &Until,
        mut each: impl FnMut(Line<'_>) -> ControlFlow<()>,
    ) {
        let mut marks = Vec::new();
        let (mut number, mut start) = (0, 0);
        each_line(chunks, until, |whole| {
            let text = without_ending(whole);
            marks.clear();
            for found in self.regex.find_iter(text) {
                if until.passed() {
                    return ControlFlow::Break(());
                }
                // `x*` is also found where there is no `x`.
                if !found.is_empty() {
                    marks.push(found.range());
                    if marks.len() >= most {
                        break;
                    }
                }
            }
            let line = Line {
                number,
                start,
                text,
                marks: &marks,
            };
            number += 1;
            start += whole.len();
            if line.marks.is_empty() {
                ControlFlow::Continue(())
            } else {
                each(line)
            }
        });
    }

    /// Give each mark of a text to `each`, as bytes of the text and from the top down.
    /// It is looked at as by [`Matcher::lines`], but nothing is kept: a text can hold
    /// as many marks as letters.
    pub fn marks<'a>(
        &self,
        chunks: impl Iterator<Item = &'a str>,
        until: &Until,
        mut each: impl FnMut(Range<usize>),
    ) {
        let mut start = 0;
        each_line(chunks, until, |whole| {
            for found in self.regex.find_iter(without_ending(whole)) {
                if until.passed() {
                    return ControlFlow::Break(());
                }
                if !found.is_empty() {
                    each(start + found.start()..start + found.end());
                }
            }
            start += whole.len();
            ControlFlow::Continue(())
        });
    }
}

/// Put the lines of a text together from its pieces and give each to `look`, with its
/// ending, until that breaks off or `until` has passed.
fn each_line<'a>(
    chunks: impl Iterator<Item = &'a str>,
    until: &Until,
    mut look: impl FnMut(&str) -> ControlFlow<()>,
) {
    // A line that goes on in the next piece.
    let mut begun = String::new();
    for chunk in chunks {
        if until.passed() {
            return;
        }
        for piece in chunk.split_inclusive('\n') {
            let flow = if begun.is_empty() && piece.ends_with('\n') {
                look(piece)
            } else {
                begun.push_str(piece);
                if !piece.ends_with('\n') {
                    continue;
                }
                let flow = look(&begun);
                begun.clear();
                flow
            };
            if flow.is_break() {
                return;
            }
        }
    }
    if !begun.is_empty() && !until.passed() {
        let _ = look(&begun);
    }
}
