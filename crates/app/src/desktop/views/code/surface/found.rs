//! From one place of a text that is looked for to the next. Where it stands is found
//! outside: see `views/code/find.rs`.

use std::ops::Range;

use agent_interface_code_text::{rows::Mode, text::Selection};
use gpui::Context;

use super::{Surface, caret::Follow};
use crate::view::find::{Found, Step};

/// Which of `places` a `step` leads to from the byte `from`. At the end it goes on with
/// the first one.
fn chosen(places: &[Range<usize>], from: usize, step: Step) -> Option<usize> {
    let last = places.len().checked_sub(1)?;
    let before = places.partition_point(|place| place.start < from);
    let up_to = places.partition_point(|place| place.start <= from);
    Some(match step {
        Step::Here if before > last => 0,
        Step::Here => before,
        Step::Above => before.checked_sub(1).unwrap_or(last),
        Step::Below if up_to > last => 0,
        Step::Below => up_to,
    })
}

impl Surface {
    /// Select the place that `step` leads to, and have it in sight in the next frame,
    /// also if it is folded away. `places` are those in the text of this `version`:
    /// `None` if it is another one by now.
    pub(in super::super) fn find(
        &mut self,
        version: u64,
        places: &[Range<usize>],
        step: Step,
        cx: &mut Context<Self>,
    ) -> Option<Found> {
        if self.open.text().version() != version {
            return None;
        }
        let selected = self.open.selection().bytes();
        let from = self.sought_from();
        // The place right at the cursor was not shown yet.
        let step = match step {
            Step::Below if selected.is_empty() => Step::Here,
            step => step,
        };
        let at = chosen(places, from, step);
        // What was found before would seem to be this text.
        let place = at.map_or(selected.start..selected.start, |at| places[at].clone());
        (self.drag, self.removed) = (None, None);
        // The cursor is at its start, as that has to be in sight where it is long.
        let selection = Selection {
            anchor: place.end,
            head: place.start,
        };
        self.open.select(self.heights(), selection);
        self.leave_put_back();
        cx.notify();
        let Some(at) = at else {
            return Some(Found::default());
        };
        if self.open.mode() == Mode::Changed {
            self.open.unfold(self.open.text().line_of(place.start));
        }
        (self.wanted, self.switched) = (None, None);
        self.follow = Some(Follow::Selected);
        Some(Found {
            places: places.len(),
            shown: at + 1,
            covered: false,
        })
    }

    /// Where a search starts: at what is selected, else at the cursor if that is in
    /// sight, else at the first line in the view.
    fn sought_from(&self) -> usize {
        let (selected, cursor) = (self.open.selection().bytes(), self.caret_part());
        let is_in_sight = || self.sight().lines.iter().any(|line| line.part == cursor);
        if !selected.is_empty() || is_in_sight() {
            selected.start
        } else {
            self.open.text().start_of(self.first_line())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_goes_round_the_places() {
        let places = [5..8, 20..23, 40..43];
        for (from, here, above, below) in [
            (20, 1, 0, 2),
            (5, 0, 2, 1),
            (40, 2, 1, 0),
            (30, 2, 1, 2),
            (2, 0, 2, 0),
            (99, 0, 2, 0),
        ] {
            let steps = [Step::Here, Step::Above, Step::Below];
            let steps = steps.map(|step| chosen(&places, from, step).unwrap());
            assert_eq!(steps, [here, above, below], "from {from}");
        }
        assert_eq!(chosen(&[], 7, Step::Below), None);
    }
}
