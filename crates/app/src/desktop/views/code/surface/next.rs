//! The row under the last change that leads to the next file.

use std::ops::Range;

use agent_interface_code_text::{place::top_of, rows::Mode};
use gpui::{App, Bounds, Context, Pixels, SharedString, Window, fill, px};

use super::{
    Surface,
    element::{baseline, paint},
    lines::Lines,
};
use crate::desktop::{components::wash, design::tokens, views::code::list::format_count};

/// The space between the last row of the code and this one.
pub(super) fn above() -> f32 {
    tokens().space.s14
}

/// The file after this one, with the lines added and removed in it. A count that
/// is not known, or 0, is not drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in super::super) struct Next {
    pub(in super::super) name: SharedString,
    pub(in super::super) added: Option<u64>,
    pub(in super::super) removed: Option<u64>,
}

impl Next {
    /// The words for the lines added and for those removed.
    pub(super) fn counts(&self) -> [Option<String>; 2] {
        [("+", self.added), ("−", self.removed)].map(|(sign, count)| {
            let count = count.filter(|count| *count > 0)?;
            Some(format!("{sign}{}", format_count(count)))
        })
    }
}

impl Surface {
    /// Name the file after this one, or say that there is none. Among the
    /// changes a row below the last one shows it, and a click on it asks for
    /// that file as a step past the last change does.
    pub(in super::super) fn set_next(&mut self, next: Option<Next>, cx: &mut Context<Self>) {
        if self.next != next {
            self.next = next;
            cx.notify();
        }
    }

    /// The next file where the changes are shown. Before the first comparison
    /// every line is, and nobody knows what is the last change.
    pub(in super::super) fn leads_on(&self) -> Option<&Next> {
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
    next: &Next,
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
    let words = lines.next(next, window);
    let letters = baseline(&words[0], row.top(), row.size.height, window);
    for words in words {
        paint(&words, x, letters, window, cx);
        x += words.width + px(t.space.s8);
    }
    for count in lines.counts(next, window) {
        paint(&count, x, letters, window, cx);
        x += count.width + px(t.space.s4);
    }
}
