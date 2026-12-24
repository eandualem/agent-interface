//! Where a line is broken to fit a view: into screen lines.
//!
//! The breaks are made by widths in columns alone. So those that are drawn,
//! those a cursor steps over and those counted in the background are the same,
//! and nothing here has to ask a font. How wide other fonts draw their
//! characters comes in as numbers, with the [`Room`].

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{columns::TAB, text::Text};

/// The bytes after which a line is broken in any case, so that nobody has to
/// look for the breaks of all of a very long one.
const STRETCH: usize = 8 * 1024;

/// The bytes after a [`STRETCH`] in which that break looks for a blank.
const SEARCH: usize = 256;

/// What a screen line has room for. One column is the width of a character of
/// the code font.
#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    /// The columns of a screen line. A space behind them is not broken off.
    pub columns: usize,
    /// The columns a Chinese, Japanese or Korean character is drawn in: fonts
    /// give all of them the same width.
    pub wide: f64,
    /// Those of all other characters that are not ASCII.
    pub widths: Widths,
}

impl Room {
    /// Whether both break every line at the same places. Widths that were put
    /// together anew can be equal without this: comparing them takes longer
    /// than it saves.
    pub(crate) fn is(&self, other: &Self) -> bool {
        self.columns == other.columns
            && self.wide == other.wide
            && Arc::ptr_eq(&self.widths.0, &other.widths.0)
    }
}

/// How wide characters are drawn that are neither ASCII nor as wide as Chinese
/// ones, in columns. Most come from other fonts. In some scripts, as in Tamil,
/// they are far wider than the columns Unicode suggests, and emoji a little.
/// One without a width here takes those columns.
///
/// A copy costs nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Widths(Arc<HashMap<Box<str>, f64>>);

impl Widths {
    /// These and some more.
    pub fn with(&self, measured: impl IntoIterator<Item = (Box<str>, f64)>) -> Self {
        let mut widths = HashMap::clone(&self.0);
        widths.extend(measured);
        Self(Arc::new(widths))
    }

    /// The characters of a text whose width is still to be measured. This
    /// looks at all of the text, so it belongs in the background.
    pub fn missing(&self, text: &Text) -> HashSet<Box<str>> {
        let mut missing = HashSet::new();
        for line in 0..text.lines() {
            let line = text.slice(text.line(line));
            if line.is_ascii() {
                continue;
            }
            let others = line
                .graphemes(true)
                .filter(|character| !character.is_ascii() && !is_full(character));
            for character in others {
                if !self.0.contains_key(character) && !missing.contains(character) {
                    missing.insert(character.into());
                }
            }
        }
        missing
    }

    fn of(&self, character: &str) -> f64 {
        let measured = self.0.get(character).copied();
        measured.unwrap_or_else(|| character.width() as f64)
    }
}

/// Which screen line a byte at a break belongs to: it ends one and starts the
/// next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    /// The one that ends there.
    Before,
    /// The one that starts there.
    #[default]
    After,
}

/// The bytes of the screen line that holds a byte, without the line ending.
/// Without a room no line is broken.
///
/// The screen line above is at its start and [`Side::Before`], the one below
/// at its end and [`Side::After`], as long as those are in the same line.
pub fn screen_line(text: &Text, room: Option<&Room>, byte: usize, side: Side) -> Range<usize> {
    let line = text.line(text.line_of(byte));
    screen_line_of(text, room, &line, byte, side)
}

/// The same for those who know the bytes of the line.
pub(crate) fn screen_line_of(
    text: &Text,
    room: Option<&Room>,
    line: &Range<usize>,
    byte: usize,
    side: Side,
) -> Range<usize> {
    let lines = screen_lines(text, room, line, byte, side);
    let holds = |line: &&Range<usize>| byte < line.end || byte == line.end && side == Side::Before;
    let line = lines.iter().find(holds).or(lines.last());
    line.cloned().unwrap_or_default()
}

/// That screen line and some of the same line around it, at least one: all
/// that are found by looking at the text once.
pub(crate) fn screen_lines(
    text: &Text,
    room: Option<&Room>,
    line: &Range<usize>,
    byte: usize,
    side: Side,
) -> Vec<Range<usize>> {
    let Some(room) = room else {
        return vec![line.clone()];
    };
    let stretch = stretch(text, line, byte.min(line.end), side);
    if stretch.is_empty() {
        return vec![stretch];
    }
    broken(&text.slice(stretch.clone()), room)
        .map(|part| stretch.start + part.start..stretch.start + part.end)
        .collect()
}

/// How many screen lines stand above each line of a text.
#[derive(Clone, Debug)]
pub struct Wraps {
    /// One more than there are lines.
    above: Vec<usize>,
}

impl Default for Wraps {
    /// Before anything is counted, each line has a single one.
    fn default() -> Self {
        Self { above: vec![0] }
    }
}

impl Wraps {
    /// Count the screen lines. This looks at all of the text, so it belongs in
    /// the background.
    pub fn new(text: &Text, room: &Room) -> Self {
        let mut above = Vec::with_capacity(text.lines() + 1);
        let mut sum = 0;
        above.push(sum);
        for line in 0..text.lines() {
            sum += count(text, &text.line(line), room);
            above.push(sum);
        }
        Self { above }
    }

    /// The screen lines above a line. One past the end of the text that was
    /// counted has a single one: it was put in since then.
    pub fn above(&self, line: usize) -> usize {
        let last = self.above.len() - 1;
        self.above[line.min(last)] + line.saturating_sub(last)
    }
}

fn count(text: &Text, line: &Range<usize>, room: &Room) -> usize {
    let (mut count, mut stretch, mut start) = (0, 0, line.start);
    while start < line.end {
        stretch += 1;
        let end = seam(text, line, stretch);
        count += broken(&text.slice(start..end), room).count();
        start = end;
    }
    count.max(1)
}

/// The stretch of a line that holds a byte.
fn stretch(text: &Text, line: &Range<usize>, byte: usize, side: Side) -> Range<usize> {
    let number = (byte - line.start) / STRETCH;
    let start = seam(text, line, number);
    let is_later = start > byte || start == line.end || start == byte && side == Side::Before;
    if number > 0 && is_later {
        return seam(text, line, number - 1)..start;
    }
    start..seam(text, line, number + 1)
}

/// Where a stretch of a line starts, from 0. Past the last one, the end of the
/// line. Only the text right there is looked at: it starts behind the first
/// blank, or else at a whole character.
fn seam(text: &Text, line: &Range<usize>, stretch: usize) -> usize {
    let from = line.start + stretch * STRETCH;
    if stretch == 0 || from >= line.end {
        return from.min(line.end);
    }
    // No code point has more than four bytes, so this is not before `from`.
    let start = text.whole((from + 3).min(line.end));
    let end = text.whole((from + SEARCH).min(line.end));
    let mut last = start;
    for (byte, character) in text.slice(start..end).grapheme_indices(true) {
        if matches!(character, " " | "\t") {
            return start + byte + 1;
        }
        // The last one may go on past the end.
        last = start + byte;
    }
    if end == line.end { line.end } else { last }
}

/// Whether a character is wide by itself, so that a line can be broken beside
/// it. Some letters of two columns are not: a word of them stays whole.
fn is_wide(character: &str) -> bool {
    character.chars().next().and_then(char::width) == Some(2)
}

/// Whether a character is as wide as Chinese ones: one of those, or a Japanese
/// or Korean one. Wide ones elsewhere in Unicode are emoji for the most part.
fn is_full(character: &str) -> bool {
    let is_there = |c: char| matches!(c, '\u{2e80}'..='\u{ffe6}' | '\u{20000}'..);
    is_wide(character) && character.starts_with(is_there)
}

/// The screen lines of a stretch. An empty one has none.
fn broken(words: &str, room: &Room) -> impl Iterator<Item = Range<usize>> {
    let mut end = 0;
    std::iter::from_fn(move || {
        let start = end;
        end += fitting(&words[start..], room);
        (end > start).then_some(start..end)
    })
}

/// How many bytes of `words` go on one screen line: at least one character, if
/// there is any.
fn fitting(words: &str, room: &Room) -> usize {
    let bytes = words.as_bytes();
    let (mut byte, mut column) = (0, 0.0);
    // Where it can be broken: behind a blank and beside a wide character, but
    // not in front of the first word, which would leave an empty screen line.
    let mut stop = None;
    let (mut in_words, mut beside_wide) = (false, false);
    while byte < bytes.len() {
        // Nothing can join two ASCII characters.
        let (length, width, is_wide) =
            if bytes[byte].is_ascii() && bytes.get(byte + 1).is_none_or(u8::is_ascii) {
                (1, 1.0, false)
            } else {
                let character = words[byte..].graphemes(true).next().unwrap_or_default();
                let width = match is_full(character) {
                    true => room.wide,
                    false => room.widths.of(character),
                };
                (character.len(), width, is_wide(character))
            };
        let is_blank = matches!(bytes[byte], b' ' | b'\t');
        if in_words && !is_blank && (is_wide || beside_wide) {
            stop = Some(byte);
        }
        let after = match bytes[byte] {
            b'\t' => ((column / TAB as f64).floor() + 1.0) * TAB as f64,
            _ => column + width,
        };
        // Nobody sees a space, so only what is in front of it has to fit.
        let needed = if bytes[byte] == b' ' { column } else { after };
        if byte > 0 && needed > room.columns as f64 {
            return stop.unwrap_or(byte);
        }
        (byte, column) = (byte + length, after);
        in_words |= !is_blank;
        if in_words && is_blank {
            stop = Some(byte);
        }
        beside_wide = is_wide;
    }
    bytes.len()
}

#[cfg(test)]
mod tests;
