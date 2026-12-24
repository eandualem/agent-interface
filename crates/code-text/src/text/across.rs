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

use super::{Change, Edited, Keeps, Text};

impl Edited {
    /// This edit made after `other`, and `other` made after this one. `None`
    /// if both change a line, or put something in at one place, where nobody
    /// can say what comes first. `None` too if the lines this one puts in are
    /// there already: an agent that writes a file as it remembers it puts back
    /// what a step took out.
    ///
    /// `other` can come from a comparison. That cannot tell which one of some
    /// equal lines was taken out, nor where lines were put in that read like
    /// those around them, so each of the lines and places counts.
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
        known: &mut HashMap<usize, Touched>,
    ) -> Option<usize> {
        let (own, added) = self.touched(change);
        let others = &other.changes;
        let mut touched = |at: usize| {
            let change = others.get(at)?;
            let touched = known.entry(at);
            let touched = touched.or_insert_with(|| other.touched_or_equal(change));
            Some(touched.clone())
        };
        let text = &self.before;
        let mut at = others.partition_point(|other| other.before.start < own.bytes.start);
        // Lines put in right where this one starts.
        if touched(at).is_some_and(|other| other.is_above(&own, text)) {
            at += 1;
        }
        let last = at.checked_sub(1).and_then(&mut touched);
        let next = touched(at);
        let is_among = match (&added, &last, &next) {
            (Some(added), Some(last), Some(next)) => {
                self.is_among(added, &own, other, at, last, next)
            }
            _ => false,
        };
        let is_apart = last.is_none_or(|other| other.is_above(&own, text))
            && next.is_none_or(|other| own.is_above(&other, text));
        if is_among || !is_apart {
            return None;
        }
        let shares_place = own.places.as_ref().is_some_and(|places| {
            // Not only of those beside this one: lines put in further on can
            // belong here, if all lines up to there read like them.
            let (first, last) = (text.start_of(places.first), text.start_of(places.last));
            let from = others.partition_point(|other| other.before.start < first);
            let to = others.partition_point(|other| other.before.start <= last);
            let mut near = from.min(at.saturating_sub(1))..to.max(at + 1);
            near.any(|at| touched(at).is_some_and(|other| own.shares_place(&other)))
        });
        let is_there = || added.is_some_and(|added| self.is_there(&added, other));
        (!shares_place && !is_there()).then_some(at)
    }

    /// The lines a change is in, of the text before and of the one after. There
    /// are none if it only puts whole lines in between two others, or takes
    /// them out there.
    fn lines_of(&self, change: &Change) -> (Range<usize>, Range<usize>) {
        let Change { before, after } = change;
        let is_whole = begins_line(&self.before, before.end) && begins_line(&self.after, after.end);
        let lines = |text: &Text, bytes: &Range<usize>| {
            text.line_of(bytes.start)..text.line_of(bytes.end) + usize::from(!is_whole)
        };
        (lines(&self.before, before), lines(&self.after, after))
    }

    /// Where a change is, and what lines it adds.
    fn touched(&self, change: &Change) -> (Touched, Option<Added>) {
        let (old, new) = self.lines_of(change);
        let added = self.added(&old, new);
        let touched = Touched {
            bytes: change.before.clone(),
            lines: old,
            is_longer: added.is_some(),
            places: added.as_ref().and_then(|added| self.places(added)),
        };
        (touched, added)
    }

    /// The same for what comes from a comparison, with all lines that it could
    /// have meant: those from the first place to the last, and if lines were
    /// taken out, those beside them that read like one of these.
    fn touched_or_equal(&self, change: &Change) -> Touched {
        let (mut touched, _) = self.touched(change);
        let Range { mut start, mut end } = touched.lines;
        if let Some(places) = &touched.places {
            start = start.min(places.first);
            end = end.max(places.last);
        }
        if count(&self.before, &change.before) > count(&self.after, &change.after) {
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
        }
        touched.lines = start..end;
        touched
    }

    /// The lines a change adds, if it does: `new` ones in the place of `old`
    /// ones. An old line that stays as it was above or below them is none of
    /// these.
    fn added(&self, old: &Range<usize>, new: Range<usize>) -> Option<Added> {
        if new.len() <= old.len() {
            return None;
        }
        let same = |pair: &(usize, usize)| self.is_same_line(*pair);
        let above = old.clone().zip(new.clone()).take_while(same).count();
        let rest = (old.start + above..old.end).rev();
        let below = rest.zip(new.clone().rev()).take_while(same).count();
        Some(if above + below == old.len() {
            let at = old.start + above;
            Added {
                old: at..at,
                new: new.start + above..new.end - below,
            }
        } else {
            Added {
                old: old.clone(),
                new,
            }
        })
    }

    /// Where some lines were put in, if that is between two others. There are
    /// several places where the lines around read like them: `b a` below an `a`
    /// gives the same text as `a b` above it.
    fn places(&self, added: &Added) -> Option<Places> {
        let Added { old, new } = added;
        if !old.is_empty() {
            return None;
        }
        let same = |pair: &(usize, usize)| self.is_same_line(*pair);
        let up = (0..old.start).rev().zip(new.clone().rev().cycle());
        let down = (old.start..self.before.lines()).zip(new.clone().cycle());
        let (up, down) = (up.take_while(same).count(), down.take_while(same).count());
        Some(Places {
            at: old.start,
            first: old.start - up,
            last: old.start + down,
        })
    }

    /// Whether the lines this edit adds can have come back around those that
    /// the disk kept beside them, by two changes that both put lines in: `last`
    /// above them, and `next`, which is number `at`. A blank line that has
    /// stayed is taken for the one in a function, and with it all that stands
    /// between that and the function.
    fn is_among(
        &self,
        added: &Added,
        own: &Touched,
        other: &Self,
        at: usize,
        last: &Touched,
        next: &Touched,
    ) -> bool {
        let above = last.lines.end..own.lines.start;
        let kept = above.chain(own.lines.end..next.lines.start);
        if kept.clone().next().is_none() {
            // Lines it only puts in have a place, and that says what comes
            // first.
            if added.old.is_empty() {
                return false;
            }
            // Of a line it makes several of, nobody knows which one that is.
            if last.is_longer && next.is_longer {
                return true;
            }
        }
        // Also in the place of as many others, or of more.
        let came = |at: usize| other.lines_of(&other.changes[at]).1;
        if came(at - 1).is_empty() || came(at).is_empty() {
            return false;
        }
        let new: HashSet<_> = words_of(&self.after, added.new.clone()).collect();
        let is_new = |text: &Text, line: usize| new.contains(&words(text.rope.line(line)));
        let text = &self.before;
        let mut is_blank = true;
        for line in kept.filter(|line| text.has_words(*line)) {
            if !is_new(text, line) {
                return false;
            }
            is_blank = false;
        }
        // Lines that were changed in their places are no function. One that is
        // back brings some, so one of the two grows, or with only blank lines
        // kept has at least several.
        let grows = last.is_longer || next.is_longer;
        let has_several = came(at - 1).len() > 1 || came(at).len() > 1;
        if !grows && !(is_blank && has_several) {
            return false;
        }
        // A blank line alone can be one in the function. Then a line of that
        // stands right at it, even if nearly all others were written anew. With
        // a bracket kept as well it is the one between two functions, and what
        // stands there belongs to the one above.
        let row = |line, keeps| {
            let byte = other.follow(text.start_of(line), keeps);
            other.after.line_of(byte)
        };
        let is_own = |row: usize| {
            let line = words(other.after.rope.line(row));
            line.contains(char::is_alphanumeric) && new.contains(&line)
        };
        let above = row(last.lines.end, Keeps::After).checked_sub(1);
        if is_blank && (above.is_some_and(is_own) || is_own(row(next.lines.start, Keeps::Before))) {
            return true;
        }
        // Of a function that is back in another form, a quarter of the lines or
        // more came with these two, or with those next to them if more such
        // lines were kept. Brackets say nothing, as any function has them.
        let is_kept = |above: usize| {
            let lines = |at: usize| other.lines_of(&other.changes[at]).0;
            let mut between = lines(above).end..lines(above + 1).start;
            between.all(|line| !text.has_words(line) || is_new(text, line))
        };
        let (mut first, mut end) = (at - 1, at + 1);
        while first > 0 && is_kept(first - 1) {
            first -= 1;
        }
        while end < other.changes.len() && is_kept(end - 1) {
            end += 1;
        }
        let came = (first..end).flat_map(|at| words_of(&other.after, came(at)));
        let came: HashSet<_> = came.collect();
        let (mut all, mut back) = (0, 0);
        for line in words_of(&self.after, added.new.clone()) {
            if line.contains(char::is_alphanumeric) {
                all += 1;
                back += usize::from(came.contains(&line));
            }
        }
        back > 0 && 4 * back >= all
    }

    /// Whether the lines this edit adds already stand in the text after
    /// `other`, where they would come to or right beside, and one of them came
    /// with `other`. Without that they can be others that were always there.
    fn is_there(&self, added: &Added, other: &Self) -> bool {
        let text = &other.after;
        let new = self.after.rope.lines_at(added.new.start);
        let new: Vec<_> = new.take(added.new.len()).map(words).collect();
        let at = |line, keeps| text.line_of(other.follow(self.before.start_of(line), keeps));
        let (first, last) = (
            at(added.old.start, Keeps::Before),
            at(added.old.end, Keeps::After),
        );
        let near = first.saturating_sub(new.len())..(last + new.len()).min(text.lines());

        let start = text.start_of(near.start);
        let above = other.changes.partition_point(|c| c.after.end < start);
        let others = other.changes[above..].iter();
        let mut came = others.map(|change| other.lines_of(change).1).peekable();
        // The last line so far that came with it.
        let mut last_came = None;
        // How many of the lines stand right above, as after Knuth, Morris and
        // Pratt: each line is read once, however many are alike.
        let mut found = 0;
        let shorter = borders(&new);
        for (line, text) in near.clone().zip(text.rope.lines_at(near.start)) {
            while came.next_if(|came| came.end <= line).is_some() {}
            if came.peek().is_some_and(|came| came.contains(&line)) {
                last_came = Some(line);
            }
            let text = words(text);
            while found > 0 && new.get(found) != Some(&text) {
                found = shorter[found - 1];
            }
            found += usize::from(new.get(found) == Some(&text));
            if found == new.len() && last_came.is_some_and(|last| last + found > line) {
                return true;
            }
        }
        false
    }

    /// Whether a line of the text before reads like one of the text after.
    fn is_same_line(&self, (old, new): (usize, usize)) -> bool {
        words(self.before.rope.line(old)) == words(self.after.rope.line(new))
    }
}

/// Lines that a change adds, `new` ones of the text after in the place of `old`
/// ones of the text before.
struct Added {
    old: Range<usize>,
    new: Range<usize>,
}

/// Where a change is in the text before.
#[derive(Clone)]
struct Touched {
    bytes: Range<usize>,
    lines: Range<usize>,
    /// It puts in more lines than it takes out.
    is_longer: bool,
    /// Where it puts in whole lines, if it does only that.
    places: Option<Places>,
}

/// The line that some were put in before, and the first and the last one where
/// they give the same text.
#[derive(Clone)]
struct Places {
    at: usize,
    first: usize,
    last: usize,
}

impl Touched {
    /// Whether this is in lines above those of the other one. If both put
    /// something in where the text ends, nobody knows.
    fn is_above(&self, other: &Self, text: &Text) -> bool {
        let is_one_end = self.bytes == other.bytes && other.bytes.start == text.end();
        self.lines.end <= other.lines.start && !is_one_end
    }

    /// Whether lines this step puts in and those `other` does can belong to one
    /// place, where nobody knows what comes first. If only one place gives the
    /// text of the step, and that is the first or the last one of `other`, it
    /// is known: a statement that was the last of its function stays in there,
    /// though the function put in below ends with the same bracket.
    fn shares_place(&self, other: &Self) -> bool {
        let (Some(own), Some(other)) = (&self.places, &other.places) else {
            return false;
        };
        let is_beside = own.first == own.last
            && own.at != other.at
            && (own.at == other.first || own.at == other.last);
        own.first <= other.last && other.first <= own.last && !is_beside
    }
}

/// For the lines up to each one: how many of the first of them are also the
/// last ones, but not all.
fn borders(lines: &[Cow<'_, str>]) -> Vec<usize> {
    let mut borders = vec![0; lines.len()];
    let mut found = 0;
    for at in 1..lines.len() {
        while found > 0 && lines[found] != lines[at] {
            found = borders[found - 1];
        }
        found += usize::from(lines[found] == lines[at]);
        borders[at] = found;
    }
    borders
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

/// Some lines of a text, each without its ending.
fn words_of(text: &Text, lines: Range<usize>) -> impl Iterator<Item = Cow<'_, str>> {
    let all = text.rope.lines_at(lines.start);
    all.take(lines.len()).map(words)
}

/// A line without its ending, which the last one may not have.
fn words(line: RopeSlice<'_>) -> Cow<'_, str> {
    let mut end = line.len_bytes();
    for ending in *b"\n\r" {
        if end > 0 && line.byte(end - 1) == ending {
            end -= 1;
        }
    }
    line.byte_slice(..end).into()
}
