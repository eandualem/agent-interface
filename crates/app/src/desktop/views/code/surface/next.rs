//! The row under the last change that leads to the next file.

use std::ops::Range;

use agent_interface_code_text::{place::top_of, rows::Mode};
use gpui::{App, Bounds, Context, Pixels, SharedString, Window, fill, px};

use super::{Surface, element::paint, lines::Lines};
use crate::desktop::{components::wash, design::tokens};

/// The space between the last row of the code and this one.
pub(super) fn above() -> f32 {
    tokens().space.s14
}

impl Surface {
    /// Name the file after this one, or say that there is none. Among the
    /// changes a row below the last one shows the name, and a click on it asks
    /// for that file as a step past the last change does.
    pub(super) fn set_next(&mut self, name: Option<SharedString>, cx: &mut Context<Self>) {
        if self.next != name {
            self.next = name;
            cx.notify();
        }
    }

    /// The name of the next file where the changes are shown. Before the first
    /// comparison every line is, and nobody knows what is the last change.
    pub(super) fn leads_on(&self) -> Option<&SharedString> {
        let next = self.next.as_ref();
        next.filter(|_| self.open.rows().mode() == Mode::Changed)
    }

    /// The edges of the row, in pixels below the top of the view, also where
    /// it is not in sight.
    pub(super) fn next_row(&self) -> Option<Range<f64>> {
        self.leads_on()?;
        let (rows, heights) = (self.open.rows(), self.heights());
        let (top, _) = self.open.place().scrolled(rows, heights);
        let start = top_of(rows, heights, rows.count_rows()) - top + f64::from(above());
        Some(start..start + f64::from(tokens().size.code_next))
    }
}

pub(super) fn draw(
    row: Bounds<Pixels>,
    name: &str,
    pointed: bool,
    lines: &Lines,
    window: &mut Window,
    cx: &mut App,
) {
    let t = tokens();
    if pointed {
        window.paint_quad(fill(row, wash(false)));
    }
    let mut x = row.left() + px(t.space.s14);
    for words in lines.next(name, window) {
        paint(&words, x, row.top(), row.size.height, window, cx);
        x += words.width + px(t.space.s8);
    }
}
