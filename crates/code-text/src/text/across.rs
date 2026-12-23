//! Two edits of the same text, each made after the other.
//!
//! A step of the person is taken back although an agent has written the file
//! since. From the text in between, one edit leads back and the other one on.
//! Where they are in different lines each can be made after the other, and
//! both ways lead to the same text. No texts are compared for it.

#[cfg(test)]
mod tests;

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    iter,
    ops::Range,
};

use ropey::RopeSlice;

use super::{Change, Edited, Text};

impl Edited {
    /// This edit made after `other`, and `other` made after this one. `None`
    /// if both change a line, or put something in at one place, where nobody
    /// can say what comes first.
    ///
    /// `other` can come from a comparison. That cannot tell which one of some
    /// equal lines was taken out, so each of them counts.
    pub(crate) fn across(&self, other: &Self) -> Option<(Self, Self)> {
        debug_assert_eq!(self.before.version, other.before.version);
        if other.is_nothing() {
            // This leads to the very text it led to before.
            let mut own = self.clone();
            own.before = other.after.clone();
            return Some((own, Self::new(&self.after, &self.after, iter::empty())));
        }
        let others = &other.changes;
        let mut edits: Vec<(Range<usize>, String)> = Vec::with_capacity(self.changes.len());
        let mut changes = Vec::with_capacity(others.len());
        let (mut passed, mut longer) = (0, 0);
        let mut known = HashMap::new();
        for change in &self.changes {
            let above = self.above(change, other, &mut known)?;
            carry(&others[passed..above], longer, &mut changes);
            let bytes = moved(&change.before, longer_below(&others[..above]));
            let with = self.after.slice(change.after.clone());
            match edits.last_mut() {
                // What kept these two apart was taken out.
                Some((last, text)) if last.end == bytes.start => {
                    last.end = bytes.end;
                    text.push_str(&with);
                }
                _ => edits.push((bytes, with.into_owned())),
            }
            (passed, longer) = (above, longer + change.longer());
        }
        carry(&others[passed..], longer, &mut changes);
        let own = other.after.clone().edit(&edits);
        let other = Self {
            before: self.after.clone(),
            after: own.after.clone(),
            changes,
        };
        Some((own, other))
    }

    /// How many changes of `other` are above one of this edit. `None` if one
    /// of them meets it. The lines of each are kept in `known`: many changes
    /// can be beside the same one, and it can have taken out many lines.
    fn above(
        &self,
        change: &Change,
        other: &Self,
        known: &mut HashMap<usize, Range<usize>>,
    ) -> Option<usize> {
        let own = Touched {
            bytes: change.before.clone(),
            lines: self.touched(change),
        };
        let others = &other.changes;
        let mut touched = |at: usize| {
            let change = others.get(at)?;
            let lines = known.entry(at);
            let lines = lines.or_insert_with(|| other.touched_or_equal(change));
            Some(Touched {
                bytes: change.before.clone(),
                lines: lines.clone(),
            })
        };
        let text = &self.before;
        let mut at = others.partition_point(|other| other.before.start < own.bytes.start);
        // Lines put in right where this one starts.
        if touched(at).is_some_and(|other| other.is_above(&own, text)) {
            at += 1;
        }
        let last = at.checked_sub(1).and_then(&mut touched);
        let is_apart = last.is_none_or(|other| other.is_above(&own, text))
            && touched(at).is_none_or(|other| own.is_above(&other, text));
        is_apart.then_some(at)
    }

    /// The lines of the text before that a change is in. There are none if it
    /// only puts whole lines in between two others.
    fn touched(&self, change: &Change) -> Range<usize> {
        let Range { start, end } = change.before;
        let is_whole =
            begins_line(&self.before, end) && begins_line(&self.after, change.after.end);
        self.before.line_of(start)..self.before.line_of(end) + usize::from(!is_whole)
    }

    /// The same, and if lines were taken out, those beside them that read like
    /// one of these.
    fn touched_or_equal(&self, change: &Change) -> Range<usize> {
        let Range { mut start, mut end } = self.touched(change);
        if count(&self.before, &change.before) <= count(&self.after, &change.after) {
            return start..end;
        }
        let rope = &self.before.rope;
        let gone = rope.lines_at(start).take(end - start);
        let gone: HashSet<_> = gone.map(words).collect();
        let is_equal = |line: usize| gone.contains(&words(rope.line(line)));
        while start > 0 && is_equal(start - 1) {
            start -= 1;
        }
        while end < self.before.lines() && is_equal(end) {
            end += 1;
        }
        start..end
    }
}

/// Where a change is in the text before.
struct Touched {
    bytes: Range<usize>,
    lines: Range<usize>,
}

impl Touched {
    /// Whether this is in lines above those of the other one. If both put
    /// something in at one place, that is only known when the other one adds
    /// to a line that is there.
    fn is_above(&self, other: &Self, text: &Text) -> bool {
        let is_known = self.bytes != other.bytes
            || !other.lines.is_empty() && other.bytes.start < text.end();
        self.lines.end <= other.lines.start && is_known
    }
}

/// Add changes to others above them, in a text that got longer above both.
fn carry(from: &[Change], longer: isize, to: &mut Vec<Change>) {
    for change in from {
        let change = Change {
            before: moved(&change.before, longer),
            after: moved(&change.after, longer),
        };
        match to.last_mut() {
            // What kept these two apart was taken out.
            Some(last) if last.before.end == change.before.start => {
                last.before.end = change.before.end;
                last.after.end = change.after.end;
            }
            _ => to.push(change),
        }
    }
}

/// By how much some changes made the text below them longer.
fn longer_below(changes: &[Change]) -> isize {
    let last = changes.last();
    last.map_or(0, |last| last.after.end as isize - last.before.end as isize)
}

fn moved(bytes: &Range<usize>, by: isize) -> Range<usize> {
    bytes.start.strict_add_signed(by)..bytes.end.strict_add_signed(by)
}

fn begins_line(text: &Text, byte: usize) -> bool {
    text.start_of(text.line_of(byte)) == byte
}

/// How many lines some bytes are in, with one they only begin.
fn count(text: &Text, bytes: &Range<usize>) -> usize {
    let last = text.line_of(bytes.end) + usize::from(!begins_line(text, bytes.end));
    last - text.line_of(bytes.start)
}

/// A line without its ending, which the last one may not have.
fn words(line: RopeSlice<'_>) -> Cow<'_, str> {
    let mut end = line.len_bytes();
    for ending in [b'\n', b'\r'] {
        if end > 0 && line.byte(end - 1) == ending {
            end -= 1;
        }
    }
    line.byte_slice(..end).into()
}
