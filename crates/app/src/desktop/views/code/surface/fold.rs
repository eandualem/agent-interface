//! The row that stands for lines folded away. A click on it shows them.

use std::ops::Range;

use agent_interface_code_text::rows::Row;
use gpui::{App, Bounds, Context, Pixels, Point, TransformationMatrix, Window, point, px, size};

use super::{
    Surface,
    element::{Placed, in_sight, paint},
    lines::{Lines, width},
};
use crate::desktop::{
    design::{colors, tokens},
    icons,
};

/// The pointer can move by less than this in a click, in pixels.
const CLICK: f32 = 4.0;

/// Whether the pointer moved so far that this is no click.
pub(super) fn is_drag(from: Point<Pixels>, to: Point<Pixels>) -> bool {
    let way = to - from;
    f32::from(way.x).hypot(f32::from(way.y)) >= CLICK
}

impl Surface {
    /// The lines of the fold at a height of the view.
    pub(super) fn fold_at(&self, at: Point<Pixels>) -> Option<Range<usize>> {
        let (heights, y) = (self.heights(), width(at.y - self.last.text.top()));
        let mut placed = in_sight(self.open.rows(), *self.open.place(), heights);
        let under = placed.find(|Placed { top, bottom, .. }| (*top..*bottom).contains(&y))?;
        match under.row {
            Row::Fold(hidden) if (0.0..heights.view).contains(&y) => Some(hidden),
            _ => None,
        }
    }

    /// The first line of the fold that a click would open. None while the
    /// pointer selects.
    pub(super) fn pointed(&self, pointer: Option<Point<Pixels>>) -> Option<usize> {
        let selects = self.drag.as_ref().is_some_and(|drag| drag.fold.is_none());
        let fold = pointer.filter(|_| !selects).and_then(|at| self.fold_at(at));
        fold.map(|hidden| hidden.start)
    }

    /// Draw again if another fold is under the pointer than in the last frame.
    pub(super) fn point(&self, pointer: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        if self.pointed(pointer) != self.last.pointed {
            cx.notify();
        }
    }

    /// The button is no longer held. A fold opens if it was pressed and is
    /// still the one under the pointer, which is None beside the code.
    pub(super) fn release(&mut self, pointer: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let pressed = self.drag.take().and_then(|drag| drag.fold);
        if let Some(fold) = pressed
            && pointer.and_then(|at| self.fold_at(at)).as_ref() == Some(&fold)
        {
            self.change(cx, |open, _| open.unfold(fold.start));
            // The lines that are in sight now are to stay there.
            self.switched = None;
        }
    }
}

/// Draw what stands on the row of a fold: how many lines it hides, and what
/// they are in.
pub(super) fn draw(
    row: Bounds<Pixels>,
    (hidden, name): (usize, Option<&str>),
    pointed: bool,
    lines: &Lines,
    window: &mut Window,
    cx: &mut App,
) {
    let (t, c) = (tokens(), colors());
    let (colour, height) = (if pointed { c.text } else { c.muted }, row.size.height);
    let icon = px(t.size.icon - 2.0);
    let mut x = row.left() + px(t.space.s14);
    let bounds = Bounds::new(
        point(x, row.top() + (height - icon) / 2.0),
        size(icon, icon),
    );
    // Like a letter, it only fails where it cannot be drawn at all.
    let _ = window.paint_svg(
        bounds,
        icons::path("chevrons-up-down"),
        None,
        TransformationMatrix::unit(),
        colour.into(),
        cx,
    );
    x += icon + px(t.space.s8);
    for words in lines.fold(hidden, name, colour, window) {
        paint(&words, x, row.top(), height, window, cx);
        x += words.width + px(t.space.s8);
    }
}
