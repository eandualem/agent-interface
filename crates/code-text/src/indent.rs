//! How far a line is indented: what Enter, Tab and Backspace do about it.
//!
//! The file says itself what a step is, so nothing is to be set. Its first
//! part is read for that at each of these keys, which takes less time than it
//! would to keep the answer right through every edit.

#[cfg(test)]
mod tests;

use std::{cmp::Reverse, ops::Range};

use crate::{
    colour::Language,
    columns::{self, TAB},
    syntax::Syntax,
    text::{Selection, Text},
    undo::{Kind, Typed},
};

/// How much of a file is read to find its indentation, in bytes.
const PART: usize = 1 << 16;

/// How many blank lines are looked past for the one that says how far the
/// next is indented.
const BLANK_LINES: usize = 100;

/// One step of indentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indent {
    /// A tab.
    Tab,
    /// Some spaces.
    Spaces(usize),
}

impl Indent {
    /// What a file uses: that of most lines, and as many spaces as most of
    /// them have more than the line above. Four where nothing tells.
    pub fn of(text: &Text) -> Self {
        let (mut tabs, mut spaced, mut steps) = (0, 0, [0; 9]);
        // The spaces of the last line with words, and those of the line being
        // read, until something else comes.
        let (mut above, mut spaces) = (0, Some(0_usize));
        for byte in text.chunks().flat_map(str::bytes).take(PART) {
            spaces = match (byte, spaces) {
                (b'\n', _) => Some(0),
                (_, None) => None,
                (b' ', Some(spaces)) => Some(spaces + 1),
                (b'\r', _) => spaces,
                (b'\t', Some(before)) => {
                    tabs += usize::from(before == 0);
                    None
                }
                (_, Some(spaces)) => {
                    spaced += usize::from(spaces > 1);
                    // One more space is not a step, but the star of a comment.
                    if let Some(count @ 2..) = spaces.checked_sub(above)
                        && let Some(step) = steps.get_mut(count)
                    {
                        *step += 1;
                    }
                    above = spaces;
                    None
                }
            };
        }
        if tabs > spaced {
            return Self::Tab;
        }
        let most = (2..steps.len()).max_by_key(|step| (steps[*step], Reverse(*step)));
        Self::Spaces(most.filter(|step| steps[*step] > 0).unwrap_or(4))
    }

    /// The columns of a step.
    fn width(self) -> usize {
        match self {
            Self::Tab => TAB,
            Self::Spaces(spaces) => spaces,
        }
    }

    /// What leads from a column to the next step.
    fn to_step(self, column: usize) -> String {
        match self {
            Self::Tab => "\t".to_owned(),
            Self::Spaces(spaces) => " ".repeat(spaces - column % spaces),
        }
    }
}

/// How a line ends that is put in at another one: as that one does, or else
/// the one above.
pub fn ending(text: &Text, line: usize) -> &'static str {
    known_ending(text, line).unwrap_or("\n")
}

/// The same, or `None` where neither has an ending. Then no line of the text has.
pub(crate) fn known_ending(text: &Text, line: usize) -> Option<&'static str> {
    let lines = [Some(line), line.checked_sub(1)];
    lines.into_iter().flatten().find_map(|line| {
        match text.start_of(line + 1) - text.line(line).end {
            0 => None,
            1 => Some("\n"),
            _ => Some("\r\n"),
        }
    })
}

/// Enter: a new line as deep as the one before it, and a step deeper after an
/// opening bracket, also with a comment behind it. If the closing one follows,
/// that gets a line of its own. Blanks around the cursor do not stay behind in
/// a line without words, nor come before those of the next one.
pub fn enter(text: &Text, syntax: Syntax<'_>, selection: Selection) -> Typed {
    let Range { start, end } = selection.bytes();
    let line = text.line_of(start);
    let from = text.start_of(line).max(text.first());
    let before = text.slice(from..start);
    let ending = ending(text, line);
    let signs = syntax.before(text, start);
    let below = below(text, syntax.language(line), blanks(&before), signs.last);
    let mut with = ending.to_owned() + &below;
    let bytes = if blanks(&before).len() == before.len() {
        from..end
    } else {
        let after = text.slice(end..text.line(text.line_of(end)).end);
        let to = end + blanks(&after).len();
        start..to
    };
    let selection = Selection::at(bytes.start + with.len());
    let after = text.slice(bytes.end..text.past(bytes.end));
    if let Some(closing) = signs.last.and_then(closing_of)
        && !signs.in_comment
        && after.starts_with(closing)
    {
        with += ending;
        with += blanks(&before);
    }
    Typed {
        edits: vec![(bytes, with)],
        selection,
        kind: Kind::Command,
    }
}

/// Tab: all lines of a selection a step deeper. Without one, on to the next
/// step, and in a line without words to where they are to begin.
pub fn tab(text: &Text, syntax: Syntax<'_>, selection: Selection) -> Typed {
    let bytes = selection.bytes();
    let line = text.line_of(bytes.start);
    let all = text.start_of(line).max(text.first())..text.line(line).end;
    let indent = Indent::of(text);
    if bytes.end > all.end || !bytes.is_empty() && bytes == all {
        let lines = text.with_words(selection.lines(text));
        let with = indent.to_step(first_column(text, selection));
        let edits = lines.map(|(_, blanks)| (blanks.start..blanks.start, with.clone()));
        return Typed::around(edits.collect(), selection);
    }
    let blanks = text.blanks(line);
    let column = columns::width(&text.slice(all.start..bytes.start));
    let wanted = wanted(text, syntax, line);
    let is_short = columns::width(&text.slice(blanks.clone())) < columns::width(&wanted);
    let (bytes, with) = if bytes.is_empty() && blanks.end == all.end && is_short {
        (blanks, wanted)
    } else {
        (bytes, indent.to_step(column))
    };
    Typed {
        selection: Selection::at(bytes.start + with.len()),
        edits: vec![(bytes, with)],
        kind: Kind::Command,
    }
}

/// Shift-Tab: all lines of the selection, or that of the cursor, a step less
/// deep.
pub fn tab_back(text: &Text, selection: Selection) -> Typed {
    let past = past_step(Indent::of(text), first_column(text, selection));
    let edits = selection.lines(text).filter_map(|line| {
        let blanks = text.blanks(line);
        let mut column = 0;
        let before = text.slice(blanks.clone());
        let gone = before.bytes().take_while(|blank| {
            let goes = column < past;
            column += if *blank == b'\t' {
                TAB - column % TAB
            } else {
                1
            };
            goes
        });
        let gone = blanks.start..blanks.start + gone.count();
        (!gone.is_empty()).then(|| (gone, String::new()))
    });
    Typed::around(edits.collect(), selection)
}

/// Where Backspace goes back to within the blanks a line starts with: to the
/// step before. `None` anywhere else.
pub fn back(text: &Text, byte: usize) -> Option<usize> {
    let blanks = text.blanks(text.line_of(byte));
    if byte <= blanks.start || byte > blanks.end {
        return None;
    }
    let before = text.slice(blanks.start..byte);
    let past = past_step(Indent::of(text), columns::width(&before));
    let spaces = before.len() - before.trim_end_matches(' ').len();
    // A tab goes alone.
    Some(byte - spaces.min(past).max(1))
}

/// Where a closing bracket typed at a byte is to stand: a step back, if it is
/// the first in its line and that is as deep as Enter made it.
pub fn closing_at(text: &Text, syntax: Syntax<'_>, byte: usize) -> usize {
    let line = text.line_of(byte);
    let blanks = text.blanks(line);
    if byte == blanks.end && text.slice(blanks) == wanted(text, syntax, line) {
        back(text, byte).unwrap_or(byte)
    } else {
        byte
    }
}

/// The bracket that closes this one.
pub(crate) fn closing_of(opening: char) -> Option<char> {
    match opening {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

/// The blanks a line starts with below one that starts with `blanks`, and whose
/// code ends with `last`.
fn below(text: &Text, language: Option<Language>, blanks: &str, last: Option<char>) -> String {
    let mut wanted = blanks.to_owned();
    let opens = match last {
        Some(':') => matches!(language, Some(Language::Python | Language::Yaml)),
        last => last.and_then(closing_of).is_some(),
    };
    if opens {
        wanted += &Indent::of(text).to_step(0);
    }
    wanted
}

/// The blanks a line is to start with, by the last one above it with words.
fn wanted(text: &Text, syntax: Syntax<'_>, line: usize) -> String {
    let mut above = (0..line).rev().take(BLANK_LINES);
    let above = above.find(|line| text.has_words(*line));
    above.map_or_else(String::new, |above| {
        let last = syntax.before(text, text.line(above).end).last;
        let blanks = text.slice(text.blanks(above));
        below(text, syntax.language(above), &blanks, last)
    })
}

fn blanks(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// The column the first line of a selection begins at. All its lines move as
/// far as this one, so they stay as they are to each other.
fn first_column(text: &Text, selection: Selection) -> usize {
    let lines = selection.lines(text);
    let first = lines.clone().find(|line| text.has_words(*line));
    columns::width(&text.slice(text.blanks(first.unwrap_or(lines.start))))
}

/// The columns from the step before one to it.
fn past_step(indent: Indent, column: usize) -> usize {
    match column % indent.width() {
        0 => indent.width(),
        past => past,
    }
}
