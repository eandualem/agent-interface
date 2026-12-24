//! What a person did to a text, to be taken back and done again.
//!
//! A step is what one press of Undo takes back. Letters typed one after the
//! other are one, so a word goes as a whole. A step holds the text before and
//! the one after it. That costs little, as they share all that is the same,
//! and going back gives the very text there was, with its version: one that
//! is on the disk is known again without comparing it.
//!
//! An agent can write the file in between. That is no step, and stays when one
//! before it is taken back, unless it changed the lines of that step.

#[cfg(test)]
mod tests;

use std::{iter, mem, ops::Range};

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
    done: Stack,
    /// Those taken back.
    undone: Stack,
    /// The last step may still grow.
    grows: bool,
}

/// Steps to be made one after the other, the next one at the end.
#[derive(Debug, Default)]
struct Stack {
    entries: Vec<Entry>,
    /// The person knows that some of these cannot be made.
    told: bool,
}

#[derive(Debug)]
enum Entry {
    Step(Step),
    /// What the disk did to the text. It is no step, but the ones below it are
    /// of the text before.
    Disk(Edited),
}

#[derive(Debug)]
struct Step {
    /// What making it does to the text: back for a step that is done, and on
    /// for one that was taken back.
    edited: Edited,
    kind: Kind,
    /// What is selected before it is made.
    from: Selection,
    /// And what then.
    to: Selection,
}

/// Why no step was taken back, or done again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unmade {
    /// There is none.
    NoStep,
    /// The lines of the step were changed on the disk since, or others were
    /// put in where it puts some in. Whoever asks again gets the nearest one
    /// that can be made. This comes only once, until the person or the disk
    /// changes the text.
    Touched,
}

impl Steps {
    /// Keep a change that was made, with what was selected before it. What was
    /// taken back until then cannot be done again.
    pub fn record(&mut self, typed: &Typed, edited: Edited, before: Selection) {
        self.undone = Stack::default();
        self.done.told = false;
        let grows = mem::replace(&mut self.grows, typed.kind != Kind::Command);
        if let Some(Entry::Step(last)) = self.done.entries.last_mut()
            && grows
            && last.goes_on(typed, &edited, before)
        {
            last.edited = edited.inverse().then(&last.edited);
            last.from = typed.selection;
            return;
        }
        self.done.entries.push(Entry::Step(Step {
            edited: edited.inverse(),
            kind: typed.kind,
            from: typed.selection,
            to: before,
        }));
    }

    /// What is typed from now on is no part of the last step.
    pub(crate) fn end(&mut self) {
        self.grows = false;
    }

    /// Keep what a text from the disk changed. `again` if the person did
    /// nothing since the one before it: then it takes the place of that one,
    /// and both were compared with the same text.
    pub fn arrived(&mut self, edited: &Edited, again: bool) {
        if edited.is_nothing() && !again {
            return;
        }
        self.grows = false;
        for stack in [&mut self.done, &mut self.undone] {
            stack.arrived(edited, again);
        }
    }

    /// The way back over the last step, and what was selected then. Lines that
    /// were changed on the disk since stay as they are.
    pub fn undo(&mut self, text: &Text) -> Result<(Edited, Selection), Unmade> {
        let step = self.done.take(text)?;
        self.grows = false;
        self.undone.entries.push(Entry::Step(step.reversed()));
        Ok((step.edited, step.to))
    }

    /// The step that was taken back last, and what was selected after it.
    pub fn redo(&mut self, text: &Text) -> Result<(Edited, Selection), Unmade> {
        let step = self.undone.take(text)?;
        self.grows = false;
        self.done.entries.push(Entry::Step(step.reversed()));
        Ok((step.edited, step.to))
    }
}

impl Stack {
    fn arrived(&mut self, edited: &Edited, again: bool) {
        self.told = false;
        let last = self.entries.pop_if(|last| matches!(last, Entry::Disk(_)));
        if let Some(Entry::Disk(last)) = last
            && !again
        {
            // Two of them are one, but for the last, which can still be
            // replaced.
            if let Some(Entry::Disk(above)) = self.entries.last_mut() {
                *above = above.then(&last);
            } else {
                self.entries.push(Entry::Disk(last));
            }
        }
        if !self.entries.is_empty() && !edited.is_nothing() {
            self.entries.push(Entry::Disk(edited.clone()));
        }
    }

    /// Take out the next step that can be made, as one of the text there is
    /// now.
    fn take(&mut self, text: &Text) -> Result<Step, Unmade> {
        let next = self.entries.last().map(|next| match next {
            Entry::Step(step) => step.edited.before(),
            Entry::Disk(edited) => edited.after(),
        });
        if next.is_none_or(|next| next.version() != text.version()) {
            return Err(Unmade::NoStep);
        }
        // What was done to the text a step begins at, by the disk and by the
        // steps that stay.
        let mut since = Edited::new(text, text, iter::empty());
        for at in (0..self.entries.len()).rev() {
            let step = match &self.entries[at] {
                Entry::Disk(edited) => {
                    since = edited.then(&since);
                    continue;
                }
                // Something that was composed and given up again.
                Entry::Step(step) if step.edited.is_nothing() => {
                    since = step.edited.inverse().then(&since);
                    continue;
                }
                Entry::Step(step) => step,
            };
            if let Some((edited, rest)) = step.edited.across(&since) {
                let step = Step {
                    edited,
                    kind: step.kind,
                    from: step.from.follow(&since),
                    to: step.to.follow(&rest),
                };
                self.entries.truncate(at);
                if at > 0 && !rest.is_nothing() {
                    self.entries.push(Entry::Disk(rest));
                }
                return Ok(step);
            }
            if !mem::replace(&mut self.told, true) {
                return Err(Unmade::Touched);
            }
            since = step.edited.inverse().then(&since);
        }
        Err(Unmade::NoStep)
    }
}

impl Step {
    /// The step that makes up for this one.
    fn reversed(&self) -> Self {
        Self {
            edited: self.edited.inverse(),
            kind: self.kind,
            from: self.to,
            to: self.from,
        }
    }

    /// Whether a change is taken back together with this step: more of the
    /// same, right where it ended. A blank begins the next word.
    fn goes_on(&self, typed: &Typed, edited: &Edited, before: Selection) -> bool {
        let text = edited.before();
        self.kind == typed.kind
            && self.from == before
            && self.edited.before().version() == text.version()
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
