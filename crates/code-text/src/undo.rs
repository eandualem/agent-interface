//! What a person did to a text, to be taken back and done again.
//!
//! A step is what one press of Undo takes back. Letters typed one after the
//! other are one, so a word goes as a whole. A step holds the text before and
//! the one after it. That costs little, as they share all that is the same,
//! and going back gives the very text there was, with its version: one that
//! is on the disk is known again without comparing it.

#[cfg(test)]
mod tests;

use std::{mem, ops::Range};

use crate::text::{Edited, Selection, Text};

/// What sort of change it is. Only some go together in one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Letters put in at the cursor.
    Typing,
    /// Text taken out before the cursor.
    DeletingBack,
    /// Text taken out after the cursor.
    DeletingForward,
    /// Anything else. It is always a step of its own.
    Command,
}

/// A change to a text that is still to be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Typed {
    /// What is put in the place of what, in order and apart.
    pub edits: Vec<(Range<usize>, String)>,
    /// What is selected then, in the text after.
    pub selection: Selection,
    /// What sort of change it is.
    pub kind: Kind,
}

impl Typed {
    /// A command that leaves the same text selected, as far as it is still
    /// there. What it puts in right at the start becomes part of that, and
    /// right at the end does not. A cursor without a selection goes on behind
    /// it.
    pub(crate) fn around(edits: Vec<(Range<usize>, String)>, selection: Selection) -> Self {
        let is_cursor = selection.anchor == selection.head;
        let after = |byte: usize| {
            let is_above = |start| start < byte || start == byte && is_cursor;
            let above = edits.iter().take_while(|(bytes, _)| is_above(bytes.start));
            above.fold(byte, |at, (bytes, with)| {
                at + with.len() - (bytes.end.min(byte) - bytes.start)
            })
        };
        let selection = Selection {
            anchor: after(selection.anchor),
            head: after(selection.head),
        };
        Self {
            edits,
            selection,
            kind: Kind::Command,
        }
    }
}

/// The steps of one text.
#[derive(Debug, Default)]
pub struct Steps {
    done: Vec<Step>,
    /// Those taken back, the last one at the end.
    undone: Vec<Step>,
    /// The last step may still grow.
    grows: bool,
}

#[derive(Debug)]
struct Step {
    edited: Edited,
    kind: Kind,
    /// What was selected before it.
    before: Selection,
    /// And what after it.
    after: Selection,
}

impl Steps {
    /// Keep a change that was made, with what was selected before it. What was
    /// taken back until then cannot be done again.
    pub fn record(&mut self, typed: &Typed, edited: Edited, before: Selection) {
        self.undone.clear();
        let grows = mem::replace(&mut self.grows, typed.kind != Kind::Command);
        if let Some(last) = self.done.last_mut()
            && grows
            && last.goes_on(typed, &edited, before)
        {
            last.edited = last.edited.then(&edited);
            last.after = typed.selection;
            return;
        }
        self.done.push(Step {
            edited,
            kind: typed.kind,
            before,
            after: typed.selection,
        });
    }

    /// The way back over the last step, and what was selected then. `None` if
    /// there is none, or if `text` is not what it led to: a program has
    /// written the file since.
    pub fn undo(&mut self, text: &Text) -> Option<(Edited, Selection)> {
        let is_after = |step: &mut Step| step.edited.after().version() == text.version();
        let step = self.done.pop_if(is_after)?;
        self.grows = false;
        let back = (step.edited.inverse(), step.before);
        self.undone.push(step);
        Some(back)
    }

    /// The step that was taken back last, and what was selected after it.
    /// `None` as for [`Steps::undo`].
    pub fn redo(&mut self, text: &Text) -> Option<(Edited, Selection)> {
        let is_before = |step: &mut Step| step.edited.before().version() == text.version();
        let step = self.undone.pop_if(is_before)?;
        self.grows = false;
        let again = (step.edited.clone(), step.after);
        self.done.push(step);
        Some(again)
    }
}

impl Step {
    /// Whether a change is taken back together with this step: more of the
    /// same, right where it ended. A blank begins the next word.
    fn goes_on(&self, typed: &Typed, edited: &Edited, before: Selection) -> bool {
        let text = edited.before();
        self.kind == typed.kind
            && self.after == before
            && self.edited.after().version() == text.version()
            && !(typed.kind == Kind::Typing && begins_with_blank(text, &typed.edits))
    }
}

/// Whether blanks are put in right after something else.
fn begins_with_blank(text: &Text, edits: &[(Range<usize>, String)]) -> bool {
    let Some((bytes, with)) = edits.first() else {
        return false;
    };
    let Some(last) = bytes.start.checked_sub(1) else {
        return false;
    };
    let above = text.slice(text.whole(last)..bytes.start);
    with.starts_with(char::is_whitespace) && !above.ends_with(char::is_whitespace)
}
