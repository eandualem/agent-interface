//! The row that stands for lines folded away, and what a click does: on such a
//! row it shows the lines.

use agent_interface_code_text::{rows::Row, walk::sight::Shown};
use gpui::{App, Bounds, Context, Pixels, Point, TransformationMatrix, Window, point, px, size};

use super::{
    Surface, SurfaceEvent,
    back::Named,
    element::{baseline, paint},
    lines::{Lines, width},
};
use crate::desktop::{
    design::{colors, tokens},
    icons,
};

/// The pointer can move by less than this in a click, in pixels.
const CLICK: f32 = 4.0;

/// What a click does something on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Button {
    /// The fold that begins with this line.
    Fold(usize),
    /// The row that leads to the next file.
    Next,
    /// The words that put this change back.
    Back(Named),
}

/// Whether the pointer moved so far that this is no click.
pub(super) fn is_drag(from: Point<Pixels>, to: Point<Pixels>) -> bool {
    let way = to - from;
    f32::from(way.x).hypot(f32::from(way.y)) >= CLICK
}

impl Surface {
    /// What is there to be clicked: at a height of the view, but for the words that
    /// put a change back.
    pub(super) fn button_at(&self, at: Point<Pixels>) -> Option<Button> {
        let y = width(at.y - self.last.text.top());
        if !(0.0..self.heights().view).contains(&y) {
            return None;
        }
        if let Some(named) = self.back_at(at) {
            return Some(Button::Back(named));
        }
        if self.next_row().is_some_and(|row| row.contains(&y)) {
            return Some(Button::Next);
        }
        match self.line_at(y)?.on {
            Row::Fold(hidden) => Some(Button::Fold(hidden.start)),
            _ => None,
        }
    }

    /// The screen line at a height of the view.
    pub(super) fn line_at(&self, y: f64) -> Option<Shown> {
        let sight = self.sight();
        let line = sight
            .at(y)
            .filter(|line| (line.top..line.bottom()).contains(&y));
        line.filter(|_| (0.0..self.heights().view).contains(&y))
            .cloned()
    }

    /// Whether the pointer is making a selection.
    pub(super) fn selects(&self) -> bool {
        self.drag.as_ref().is_some_and(|drag| drag.button.is_none())
    }

    /// What a click would be on. Nothing while the pointer selects.
    pub(super) fn pointed(&self, pointer: Option<Point<Pixels>>) -> Option<Button> {
        pointer
            .filter(|_| !self.selects())
            .and_then(|at| self.button_at(at))
    }

    /// Draw again if something else to click is under the pointer than in the
    /// last frame, or if it is over another change, which shows its button.
    pub(super) fn point(&self, pointer: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        if self.pointed(pointer) != self.last.pointed || self.over(pointer) != self.last.over {
            cx.notify();
        }
    }

    /// The button of the mouse is no longer held. This is a click if what was
    /// pressed is still under the pointer, which is None beside the code. One in
    /// the text that has selected nothing brings the caret.
    pub(super) fn release(
        &mut self,
        pointer: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        if drag.puts_caret.is_some() && self.open.selection().bytes().is_empty() {
            self.bring_caret(window, cx);
        }
        let pressed = drag.button;
        match pressed.filter(|_| pressed == pointer.and_then(|at| self.button_at(at))) {
            Some(Button::Fold(line)) => {
                self.change(cx, |open, _| open.unfold(line));
                // The lines that are in sight now are to stay there.
                self.switched = None;
            }
            Some(Button::Next) => cx.emit(SurfaceEvent::NextFile),
            Some(Button::Back(named)) => self.put_back(named, cx),
            None => {}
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
    let words = lines.fold(hidden, name, colour, window);
    let letters = baseline(&words[0], row.top(), height, window);
    for words in words {
        paint(&words, x, letters, window, cx);
        x += words.width + px(t.space.s8);
    }
}
