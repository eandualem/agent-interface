//! The code of one file, drawn natively and only as far as it is in sight.
//!
//! The text, its rows and the reader's place are kept by
//! `agent-interface-code-text`, which knows nothing of how it looks. Here they
//! are drawn, as one element, and the wheel moves them.

use agent_interface_code_text::{open::Open, place::Heights, rows::Mode};
use gpui::{Context, IntoElement, Render, ScrollWheelEvent, Window, canvas, div, prelude::*, px};

use crate::desktop::design::tokens;

#[cfg(test)]
mod bench;
mod element;
mod lines;
#[cfg(test)]
mod tests;

/// One open file as it is shown.
pub(super) struct Surface {
    /// Only [`Surface::change`] and the wheel change it.
    open: Open,
    /// The columns of the longest line of both texts.
    widest: usize,
    /// How far the text is scrolled sideways, in pixels. Numbers and marks
    /// stay where they are.
    across: f64,
    /// `None` until the first frame, which knows the font.
    lines: Option<lines::Lines>,
    last: Frame,
}

/// What the last frame knew, for what happens before the next one.
#[derive(Clone, Copy, Default)]
struct Frame {
    /// The height of the view.
    height: f64,
    /// The most the text can be scrolled sideways.
    across: f64,
}

impl Surface {
    pub(super) fn new(open: Open, widest: usize) -> Self {
        Self {
            open,
            widest,
            across: 0.0,
            lines: None,
            last: Frame::default(),
        }
    }

    /// Edit the file, take what the background made for it or go somewhere in
    /// it. All but the wheel goes through here, so that no line is drawn as it
    /// was before.
    fn change<R>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Open, Heights) -> R,
    ) -> R {
        let heights = self.heights();
        let answer = change(&mut self.open, heights);
        if let Some(lines) = &mut self.lines {
            lines.forget();
        }
        cx.notify();
        answer
    }

    /// Every step counts at once, and the next frame draws the sum of them.
    fn wheel(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let step = event.delta.pixel_delta(px(tokens().size.code_row));
        let (across, down) = (f64::from(f32::from(step.x)), f64::from(f32::from(step.y)));
        let before = (self.across, *self.open.place());
        // A finger never goes quite straight, so a step is only of one way.
        if across.abs() > down.abs() {
            let most = self.last.across;
            self.across = (self.across.min(most) - across).clamp(0.0, most);
        } else {
            self.open.scroll(self.heights(), -down);
        }
        // A trackpad glides on past an end, and a frame draws all around us.
        if before != (self.across, *self.open.place()) {
            cx.notify();
        }
    }

    fn heights(&self) -> Heights {
        let (size, view) = (&tokens().size, self.last.height);
        let foot = match self.open.rows().mode() {
            Mode::Changed => f64::from(size.code_foot),
            Mode::Whole => {
                f64::from(size.code_foot_whole).max(f64::from(size.code_foot_share) * view)
            }
        };
        Heights {
            row: size.code_row.into(),
            fold: size.code_fold.into(),
            head: tokens().space.s4.into(),
            foot,
            view,
        }
    }
}

impl Render for Surface {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = cx.entity();
        div()
            .id("code-surface")
            .size_full()
            .on_scroll_wheel(cx.listener(Self::wheel))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        surface.update(cx, |surface, cx| surface.draw(bounds, window, cx));
                    },
                )
                .size_full(),
            )
    }
}
