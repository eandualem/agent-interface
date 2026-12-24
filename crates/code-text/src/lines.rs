//! Commands for whole lines: those of a selection, or that of the cursor.
//!
//! Every line keeps its bytes and its ending when it moves, but for the last
//! one: which ending stands there, or none, belongs to the place. So a file
//! that ends without a line feed goes on to do so, and no two lines join.
//!
//! The place below the last line feed is no line. There these do nothing, but
//! for a comment, which can begin there.

#[cfg(test)]
mod tests;

use std::{ops::Range, str};

use crate::{
    colour::Language,
    indent::ending,
    motion::{at_column, column_of},
    syntax::Syntax,
    text::{Selection, Text},
    typing,
    undo::{Kind, Typed},
};

/// Make comments of the lines, or if all are some, take that back. Blank lines
/// among others are left out. The first line tells the language of all; nothing
/// happens in one without comments.
pub fn comment(text: &Text, syntax: Syntax<'_>, selection: Selection) -> Typed {
    let lines = selection.lines(text);
    let language = syntax.language(lines.start);
    let mark = language.and_then(Language::line_comment);
    let Some(mark) = mark.and_then(|mark| str::from_utf8(mark).ok()) else {
        return nothing(selection);
    };
    let mut all: Vec<_> = text.with_words(lines.clone()).collect();
    if all.is_empty() {
        all.extend(lines.map(|line| (line, text.blanks(line))));
    }
    let marks: Option<Vec<_>> = all
        .iter()
        .map(|(line, blanks)| commented(text, *line, blanks.end, mark))
        .collect();
    let edits = if let Some(marks) = marks {
        marks
            .into_iter()
            .map(|mark| (mark, String::new()))
            .collect()
    } else {
        let blanks = all.iter().map(|(_, blanks)| blanks);
        let depth = blanks.clone().map(|blanks| blanks.len()).min().unwrap_or(0);
        let places = blanks.map(|blanks| blanks.start + depth);
        places.map(|at| (at..at, format!("{mark} "))).collect()
    };
    Typed::around(edits, selection)
}

/// What makes a comment of a line whose words begin at `start`, with the blank
/// after it. `None` also for `///`, `//!` and `#!`: these say something else,
/// and without their first signs nothing would be right.
fn commented(text: &Text, line: usize, start: usize, mark: &str) -> Option<Range<usize>> {
    let words = text.slice(start..text.line(line).end);
    let rest = words.strip_prefix(mark)?;
    let blank = usize::from(rest.starts_with(' '));
    // After `#` a slash begins a path.
    let is_other = rest.starts_with('!') || mark == "//" && rest.starts_with('/');
    (!is_other).then(|| start..start + mark.len() + blank)
}

/// Move the lines below the next one.
pub fn move_down(text: &Text, selection: Selection) -> Typed {
    let lines = selection.lines(text);
    if lines.end >= text.lines() {
        return nothing(selection);
    }
    let (start, end) = (start_of(text, lines.start), text.line(lines.end - 1).end);
    let other = text.line(lines.end);
    let last = text.start_of(lines.end + 1) - other.end;
    let above = text.slice(other.clone()) + text.slice(end..other.start);
    let longer = above.len();
    let after = |byte| longer + if byte > end { end + last } else { byte };
    command(
        Selection {
            anchor: after(selection.anchor),
            head: after(selection.head),
        },
        [
            (start..start, above.into_owned()),
            (end..other.end, String::new()),
        ],
    )
}

/// Move the lines above the one before them.
pub fn move_up(text: &Text, selection: Selection) -> Typed {
    let lines = selection.lines(text);
    if lines.start == 0 || lines.start >= text.lines() {
        return nothing(selection);
    }
    let (start, end) = (text.start_of(lines.start), text.line(lines.end - 1).end);
    let other = start_of(text, lines.start - 1)..text.line(lines.start - 1).end;
    let last = start - other.end;
    let below = text.slice(other.end..start) + text.slice(other.clone());
    let shorter = below.len();
    let after = |byte| {
        let byte = if byte > end { end + last } else { byte };
        byte - shorter
    };
    command(
        Selection {
            anchor: after(selection.anchor),
            head: after(selection.head),
        },
        [
            (other.start..start, String::new()),
            (end..end, below.into_owned()),
        ],
    )
}

/// Put a copy of the lines above them, and stay in that one.
pub fn copy_up(text: &Text, selection: Selection) -> Typed {
    copy(text, selection, false)
}

/// Put a copy of the lines below them, and go on in that one.
pub fn copy_down(text: &Text, selection: Selection) -> Typed {
    copy(text, selection, true)
}

/// The copy is what Undo takes out again, so it is put in where the person has
/// asked for it, though the text would read the same the other way round.
fn copy(text: &Text, selection: Selection, is_below: bool) -> Typed {
    let lines = selection.lines(text);
    if lines.start >= text.lines() {
        return nothing(selection);
    }
    let last = lines.end - 1;
    let (start, end) = (start_of(text, lines.start), text.line(last).end);
    let (copy, ending) = (text.slice(start..end), ending(text, last));
    if !is_below {
        return command(selection, [(start..start, copy.into_owned() + ending)]);
    }
    let longer = copy.len() + ending.len();
    let next = text.start_of(lines.end);
    let put = if next > end {
        copy.into_owned() + ending
    } else {
        // The last line has no ending, and the copy is to have none.
        ending.to_owned() + &copy
    };
    let selection = Selection {
        anchor: selection.anchor + longer,
        head: selection.head + longer,
    };
    command(selection, [(next..next, put)])
}

/// Delete the lines. The cursor keeps its column in the one that follows.
pub fn delete(text: &Text, selection: Selection) -> Typed {
    let lines = selection.lines(text);
    if lines.start >= text.lines() {
        return nothing(selection);
    }
    let column = column_of(text, selection.head);
    let (start, end) = (start_of(text, lines.start), text.start_of(lines.end));
    let (bytes, cursor) = if lines.end < text.lines() {
        let below = at_column(text, lines.end, column);
        (start..end, start + below - end)
    } else if lines.start > 0 && text.line(lines.end - 1).end == end {
        // The last line has no ending: that of the one above goes with it.
        let above = lines.start - 1;
        (text.line(above).end..end, at_column(text, above, column))
    } else {
        (start..end, start)
    };
    command(Selection::at(cursor), [(bytes, String::new())])
}

/// Take the line of the cursor out. Gives its words, always with an ending, for a
/// place where there is one. `None` where the cursor is in no line.
pub fn cut(text: &Text, cursor: usize) -> Option<(String, Typed)> {
    let line = text.line_of(cursor);
    (line < text.lines()).then(|| {
        let words = text.slice(start_of(text, line)..text.line(line).end);
        let words = words.into_owned() + ending(text, line);
        (words, delete(text, Selection::at(cursor)))
    })
}

/// Put such a line above the one of the cursor, which stays where it is in that.
pub fn paste(text: &Text, cursor: usize, words: &str) -> Typed {
    let above = start_of(text, text.line_of(cursor));
    let pasted = typing::paste(text, Selection::at(above), words);
    Typed::around(pasted.edits, Selection::at(cursor))
}

/// Make one line of all, or of the one the cursor is in and the next, with a
/// blank in the place of each line ending and the blanks around it.
pub fn join(text: &Text, selection: Selection) -> Typed {
    let mut lines = selection.lines(text);
    if lines.len() == 1 {
        lines.end += 1;
    }
    if lines.end > text.lines() {
        return nothing(selection);
    }
    let words_end = |line| {
        let line = text.line(line);
        line.start + text.slice(line).trim_end_matches([' ', '\t']).len()
    };
    let mut edits = Vec::new();
    // Where the words end that the next ones are put behind.
    let mut above = None;
    for line in lines.clone().filter(|line| text.has_words(*line)) {
        let blanks = text.blanks(line);
        match above {
            Some(above) => edits.push((above..blanks.end, " ".to_owned())),
            // Blank lines before the first words go, the depth of these stays.
            None if line > lines.start => {
                edits.push((start_of(text, lines.start)..blanks.start, String::new()));
            }
            None => {}
        }
        above = Some(words_end(line));
    }
    // And blank ones after the last.
    let above = above.unwrap_or_else(|| start_of(text, lines.start));
    let end = text.line(lines.end - 1).end;
    if above < end {
        edits.push((above..end, String::new()));
    }
    match edits.first() {
        Some((bytes, _)) if selection.anchor == selection.head => {
            let cursor = Selection::at(bytes.start);
            Typed {
                edits,
                selection: cursor,
                kind: Kind::Command,
            }
        }
        _ => Typed::around(edits, selection),
    }
}

/// Where the text of a line starts, after the mark some files start with.
fn start_of(text: &Text, line: usize) -> usize {
    text.blanks(line).start
}

fn nothing(selection: Selection) -> Typed {
    command(selection, [])
}

/// Those edits that touch become one.
fn command<const N: usize>(selection: Selection, all: [(Range<usize>, String); N]) -> Typed {
    let mut edits: Vec<(Range<usize>, String)> = Vec::with_capacity(N);
    for (bytes, with) in all {
        match edits.last_mut() {
            Some((last, text)) if last.end == bytes.start => {
                last.end = bytes.end;
                text.push_str(&with);
            }
            _ => edits.push((bytes, with)),
        }
    }
    Typed {
        edits,
        selection,
        kind: Kind::Command,
    }
}
