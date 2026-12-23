//! Brackets and quotes that close themselves.
//!
//! A closing sign that came by itself is typed over and deleted together with
//! its opening one, but only as long as the cursor has not left the pair. One
//! the person typed, or that was there before, is text like any other.

#[cfg(test)]
mod tests;

use std::ops::Range;

use crate::{
    colour::Language,
    indent::closing_of,
    syntax::{MOST, Syntax},
    text::{Edited, Keeps, Selection, Text},
    typing::{self, Reach},
    undo::{Kind, Typed},
};

/// What a sign may stand before and still close itself, besides a blank and
/// the end of the line. Anything else is likely to belong into the brackets.
const BEFORE: &str = ";:.,=)]}>";

/// The pairs around the cursor whose closing sign came by itself.
#[derive(Clone, Debug, Default)]
pub struct Pairs {
    /// Where the two signs of each start, from the outer to the inner pair.
    put: Vec<Range<usize>>,
}

impl Pairs {
    /// Letters typed, in the place of what is selected. An opening sign comes
    /// with its closing one, or goes around the selection. A closing one that
    /// came by itself is passed.
    pub fn insert(
        &self,
        text: &Text,
        syntax: Syntax<'_>,
        selection: Selection,
        letters: &str,
    ) -> Typed {
        let mut typed = typing::insert(text, syntax, selection, letters);
        let mut all = letters.chars();
        let (Some(sign), None) = (all.next(), all.next()) else {
            return typed;
        };
        let bytes = selection.bytes();
        if !bytes.is_empty() {
            return around(text, selection, sign).unwrap_or(typed);
        }
        let next = text.slice(bytes.start..text.past(bytes.start));
        let is_own = self.put.last().is_some_and(|pair| pair.end == bytes.start);
        if is_own && next == letters {
            typed.edits.clear();
            typed.selection = Selection::at(bytes.start + letters.len());
        } else if let Some(closing) = closes(text, syntax, bytes.start, sign)
            && next
                .chars()
                .next()
                .is_none_or(|next| next.is_whitespace() || BEFORE.contains(next))
        {
            typed.edits[0].1.push(closing);
        }
        typed
    }

    /// Delete what is selected, or else what is before the cursor: an empty
    /// pair as a whole, if its closing sign came by itself.
    pub fn delete_back(&self, text: &Text, selection: Selection, reach: Reach) -> Typed {
        match self.put.last() {
            Some(pair) if pair.len() == 1 && pair.end == selection.head && reach != Reach::Line => {
                let both = pair.start..pair.end + 1;
                typing::delete(selection, both, reach, Kind::DeletingBack)
            }
            _ => typing::delete_back(text, selection, reach),
        }
    }

    /// Remember the closing sign that was put in, if one was: only that is
    /// text typed behind the cursor.
    pub(crate) fn put(&mut self, typed: &Typed) {
        let head = typed.selection.head;
        if typed.kind == Kind::Typing
            && let [(bytes, with)] = typed.edits.as_slice()
            && head < bytes.start + with.len()
        {
            self.put.push(bytes.start..head);
        }
    }

    /// Stay with the pairs after an edit. One is forgotten if either of its
    /// signs is gone, or another character stands in its place, and so is one
    /// the cursor has left.
    pub(crate) fn follow(&mut self, edited: &Edited, cursor: usize) {
        // Where a sign is now. Each is one byte long.
        let now = |sign: usize| {
            let (start, end) = (
                edited.follow(sign, Keeps::After),
                edited.follow(sign + 1, Keeps::Before),
            );
            let is_there = end == start + 1
                && edited.before().slice(sign..sign + 1) == edited.after().slice(start..end);
            is_there.then_some(start)
        };
        self.put.retain_mut(|pair| {
            let (Some(start), Some(end)) = (now(pair.start), now(pair.end)) else {
                return false;
            };
            *pair = start..end;
            true
        });
        self.keep_around(cursor);
    }

    /// Forget the pairs the cursor is not in.
    pub(crate) fn keep_around(&mut self, cursor: usize) {
        self.put
            .retain(|pair| pair.start < cursor && cursor <= pair.end);
    }
}

/// Put a sign and its closing one around what is selected. `None` for another
/// character, around blanks, and for a quote typed over a quote.
fn around(text: &Text, selection: Selection, sign: char) -> Option<Typed> {
    let closing = closing_of(sign).or(is_quote(sign).then_some(sign))?;
    let Range { start, end } = selection.bytes();
    let selected = text.slice(start..end);
    let is_replaced = is_quote(sign) && selected.len() == 1 && selected.starts_with(is_quote);
    (!is_replaced && !selected.trim().is_empty()).then(|| Typed {
        edits: vec![(start..start, sign.into()), (end..end, closing.into())],
        selection: Selection {
            anchor: selection.anchor + sign.len_utf8(),
            head: selection.head + sign.len_utf8(),
        },
        kind: Kind::Command,
    })
}

/// The sign that closes one typed at a byte, if that opens something there.
fn closes(text: &Text, syntax: Syntax<'_>, byte: usize, sign: char) -> Option<char> {
    if let Some(closing) = closing_of(sign) {
        return Some(closing);
    }
    if !is_quote(sign) {
        return None;
    }
    let line = text.line_of(byte);
    let start = text.start_of(line);
    if byte - start > MOST {
        // Nobody can tell whether that is code.
        return None;
    }
    let language = syntax.language(line)?;
    let quotes = match language {
        // In prose it is an apostrophe as often.
        Language::Markdown => "",
        Language::Rust | Language::Json => "\"",
        Language::Python | Language::Toml | Language::Yaml => "\"'",
        Language::Script | Language::TypeScript | Language::Shell => "\"'`",
    };
    let before = text.slice(start..byte);
    let word = before
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
        .next();
    let word = word.unwrap_or_default().to_ascii_lowercase();
    // After a letter it ends something, or is an apostrophe, but some letters
    // belong to the string after them.
    let may_open = match language {
        Language::Rust => matches!(word.as_str(), "" | "b" | "r" | "br" | "c" | "cr"),
        Language::Python => matches!(
            word.as_str(),
            "" | "b" | "f" | "r" | "u" | "br" | "rb" | "fr" | "rf"
        ),
        // Only where a value begins: within plain words it is one of them.
        Language::Yaml => {
            let last = before.trim_end().chars().next_back();
            last.is_none_or(|last| ":-[{,".contains(last))
        }
        _ => word.is_empty(),
    };
    // Three in a row are typed as they are. In a string or comment none opens
    // anything.
    let opens = quotes.contains(sign)
        && may_open
        && !before.ends_with(sign)
        && syntax.before(text, byte).in_code;
    opens.then_some(sign)
}

fn is_quote(sign: char) -> bool {
    matches!(sign, '"' | '\'' | '`')
}
