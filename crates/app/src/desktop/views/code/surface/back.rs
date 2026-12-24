//! "Undo change": a click puts the lines of the base text back in the place of one
//! change.
//!
//! The button is there while the pointer is over a line of the change, at the right edge
//! of the first of its screen lines in sight. Only among the changes: in the whole file
//! the lines taken out are not seen, and nothing is put back that nobody sees.
//!
//! What comes of it is unsaved, as all that somebody types, and one step of Undo.

use agent_interface_code_text::{
    diff,
    rows::{Hunk, Mode, Row},
    walk::sight::Shown,
};
use gpui::{App, Bounds, Context, Pixels, Point, Window, fill, point, px};

use super::{
    Frame, Surface,
    element::{baseline, paint},
    lines::{Lines, width},
    steps::Stepped,
};
use crate::desktop::{
    components::wash,
    design::{colors, tokens},
};

/// A change by its lines, and by the versions of both texts that they are of. So it is
/// never taken for one that came in its place while the button was held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Named {
    base: (usize, usize),
    current: (usize, usize),
    versions: [u64; 2],
}

/// Where the button stands.
#[derive(Clone, Copy, Debug)]
pub(super) struct Place {
    pub(super) bounds: Bounds<Pixels>,
    /// It is on a line taken out, and not on one put in.
    is_removed: bool,
}

/// The number of the change that a screen line is of.
fn change_of(line: &Shown) -> Option<usize> {
    match line.on {
        Row::Removed { change, .. } | Row::Added { change, .. } => Some(change),
        Row::Same { .. } | Row::Fold(_) => None,
    }
}

impl Surface {
    fn name(&self, change: &Hunk) -> Named {
        Named {
            base: (change.base.start, change.base.end),
            current: (change.current.start, change.current.end),
            versions: [self.open.base().version(), self.open.text().version()],
        }
    }

    /// The number of the change with this name, as long as there is one.
    fn number_of(&self, named: Named) -> Option<usize> {
        let changes = self.open.rows().changes();
        let start = named.current.0;
        let number = changes.binary_search_by_key(&start, |change| change.current.start);
        let number = number.ok()?;
        (self.name(&changes[number]) == named).then_some(number)
    }

    /// The change of which a line is at this height of the view, wherever the pointer is
    /// on it.
    fn change_under(&self, at: Point<Pixels>) -> Option<Named> {
        let rows = self.open.rows();
        if rows.mode() != Mode::Changed {
            return None;
        }
        let line = self.line_at(width(at.y - self.last.text.top()))?;
        Some(self.name(&rows.changes()[change_of(&line)?]))
    }

    /// The change whose button was drawn here in the last frame.
    pub(super) fn back_at(&self, at: Point<Pixels>) -> Option<Named> {
        let named = self.last.over?;
        let is_on = self.last.back?.bounds.contains(&at);
        (is_on && self.number_of(named).is_some()).then_some(named)
    }

    /// Over which change the pointer is. None while it selects. On the button this is the
    /// one that has it, whatever line lies below that: of a change with hardly a pixel in
    /// sight the button would go on the way to it.
    pub(super) fn over(&self, pointer: Option<Point<Pixels>>) -> Option<Named> {
        let at = pointer.filter(|_| !self.selects())?;
        self.back_at(at).or_else(|| self.change_under(at))
    }

    /// The first screen line in sight of a change.
    fn first_in_sight(&self, change: usize) -> Option<Shown> {
        let sight = self.sight();
        let mut lines = sight.lines.iter();
        lines.find(|line| change_of(line) == Some(change)).cloned()
    }

    /// Where the button of a change stands that is so wide: at the first of its screen
    /// lines in sight, and whole where the edge of the view cuts that.
    fn place_of(&self, named: Named, long: Pixels) -> Option<Place> {
        let line = self.first_in_sight(self.number_of(named)?)?;
        let (text, heights) = (self.last.text, self.heights());
        let top = line.top.min(heights.view - heights.row).max(0.0);
        let top = text.top() + px(top as f32);
        let right = text.right() - px(tokens().space.s14);
        let left = (right - long).max(text.left());
        Some(Place {
            bounds: Bounds::from_corners(
                point(left, top),
                point(right, top + px(heights.row as f32)),
            ),
            is_removed: matches!(line.on, Row::Removed { .. }),
        })
    }

    /// Say for this frame over which change the pointer is and where the button of that
    /// stands. `before` is the last frame.
    pub(super) fn place_back(
        &mut self,
        before: &Frame,
        pointer: Option<Point<Pixels>>,
        lines: &Lines,
        window: &Window,
    ) {
        let Some(at) = pointer.filter(|_| !self.selects()) else {
            return;
        };
        let was_on = before.back.filter(|place| place.bounds.contains(&at));
        let was_on = was_on.and(before.over);
        if was_on.is_none() && self.change_under(at).is_none() {
            return;
        }
        let long = lines.back(false, window).width + px(2.0 * tokens().space.s8);
        // If it stands there no longer, as the text was scrolled, the line counts.
        let stays = was_on.and_then(|named| Some((named, self.place_of(named, long)?)));
        let stays = stays.filter(|(_, place)| place.bounds.contains(&at));
        let found = stays.or_else(|| {
            let named = self.change_under(at)?;
            Some((named, self.place_of(named, long)?))
        });
        if let Some((named, place)) = found {
            self.last.over = Some(named);
            self.last.back = Some(place).filter(|_| self.can_be_put_back(named));
        }
    }

    /// Whether the base text is known for what it was. In a new file it is not, as an
    /// empty one is not what was before. Signs that stand for broken bytes would not be
    /// the bytes there were, and they are looked for once for a change.
    fn can_be_put_back(&mut self, named: Named) -> bool {
        let base = self.open.base();
        if self.open.wants_comparison() || self.jobs.is_rebasing() || base.end() == 0 {
            return false;
        }
        if let Some((known, is_whole)) = self.has_whole_base
            && known == named
        {
            return is_whole;
        }
        let (start, end) = named.base;
        let lines = base.slice(base.start_of(start)..base.start_of(end));
        let is_whole = !lines.contains(char::REPLACEMENT_CHARACTER);
        self.has_whole_base = Some((named, is_whole));
        is_whole
    }

    /// Put a change back. It goes the way of a letter, but no caret is needed and none
    /// comes: who reads on with Space is not to type.
    pub(super) fn put_back(&mut self, named: Named, cx: &mut Context<Self>) {
        let Some(number) = self.number_of(named) else {
            return;
        };
        if !self.saving.claim(cx) {
            return;
        }
        let line = self.first_in_sight(number);
        let below = line.map_or(0.0, |line| line.top.max(0.0));
        let change = &self.open.rows().changes()[number];
        let typed = diff::put_back(self.open.base(), self.open.text(), change);
        (self.removed, self.saving.unmade) = (None, None);
        self.change(cx, |open, heights| {
            // Undo leads back to where the cursor was before the step.
            open.select(heights, typed.selection);
            open.change(heights, &typed);
        });
        self.settle(cx);
        self.stand_at_put_back(named.current.0, below);
        (self.stepped, self.switched) = (Some(Stepped::Back), None);
    }

    /// Have the line that was put back stand where the change stood. The cursor keeps it
    /// out of a fold, and with the line at the top held the view could be anywhere in
    /// that. Where nothing stands there any more, at the end of the file, what is above it
    /// stays in its place.
    fn stand_at_put_back(&mut self, line: usize, below: f64) {
        let (text, heights) = (self.open.text(), self.heights());
        let last = text.lines().saturating_sub(1);
        let (line, byte, below) = if line <= last {
            (line, 0, below)
        } else {
            (last, text.line(last).end, (below - heights.row).max(0.0))
        };
        let row = self.open.rows().row_of(line);
        self.open.scroll_to(heights, row, byte, below);
    }

    /// Where a change can be pointed at, and where its button is.
    #[cfg(test)]
    pub(in super::super) fn places_of(&self, change: usize) -> [Option<Point<Pixels>>; 2] {
        let line = self.first_in_sight(change);
        let line = line.map(|line| {
            let middle = line.top + line.part.height / 2.0;
            self.last.text.origin + point(px(1.0), px(middle as f32))
        });
        [line, self.last.back.map(|place| place.bounds.center())]
    }
}

/// Draw the button. Its ground has the colour of its line, and nothing of what the line
/// says there is seen through it.
pub(super) fn draw(place: Place, pointed: bool, lines: &Lines, window: &mut Window, cx: &mut App) {
    let c = colors();
    let scale = window.scale_factor();
    let whole = |at: Pixels| px((f32::from(at) * scale).round() / scale);
    let corner = |at: Point<Pixels>| point(whole(at.x), whole(at.y));
    let ground = Bounds::from_corners(
        corner(place.bounds.origin),
        corner(place.bounds.bottom_right()),
    );
    let colour = match place.is_removed {
        true => c.removed_wash,
        false => c.added_wash,
    };
    for colour in [c.surface, colour] {
        window.paint_quad(fill(ground, colour));
    }
    if pointed {
        window.paint_quad(fill(ground, wash(true)));
    }
    let words = lines.back(pointed, window);
    let letters = baseline(&words, ground.top(), ground.size.height, window);
    let x = ground.left() + px(tokens().space.s8);
    paint(&words, x, letters, window, cx);
}
