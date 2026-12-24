//! What the bar over an open repository has at its end: the arrows that lead
//! from one change to the next.

use gpui::{Context, Focusable, div, prelude::*, px};

use super::{Code, file::Step, open::Opened};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    views::reader_bar,
};

impl Opened {
    /// Whether a step can lead to a change. It cannot where the same words stand
    /// in place of every file.
    fn has_steps(&self) -> bool {
        let says_why = self.worktree_gone || self.store_error.is_some() || self.error.is_some();
        !says_why && self.read.as_ref().is_some_and(|read| !read.rows.is_empty())
    }
}

impl Code {
    /// The controls of the bar: an arrow to the change before and one to the
    /// change after, as long as there are any.
    pub(in crate::desktop::views) fn bar_controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        let controls = reader_bar::controls();
        if !self.open.as_ref().is_some_and(Opened::has_steps) {
            return controls;
        }
        controls
            .child(arrow(Step::Previous, cx))
            .child(arrow(Step::Next, cx))
    }
}

/// An arrow that does what F7 or Shift+F7 does, from wherever the keyboard is,
/// and leaves that in the file.
fn arrow(step: Step, cx: &mut Context<Code>) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let (id, icon, words) = match step {
        Step::Previous => ("code-previous-change", "chevron-up", "Previous change"),
        Step::Next => ("code-next-change", "chevron-down", "Next change"),
    };
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(t.size.reader_control))
        .rounded(px(t.radius.icon_button))
        .cursor_pointer()
        .hover(|el| el.bg(ui::wash(false)))
        .debug_selector(move || id.into())
        .role(gpui::accesskit::Role::Button)
        .aria_label(words)
        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(words)).into())
        .child(ui::icon(icon, t.size.icon, c.muted))
        .on_click(cx.listener(move |code, _, window, cx| {
            code.file.update(cx, |file, cx| file.step(step, cx));
            let focus = code.file.focus_handle(cx);
            window.focus(&focus, cx);
        }))
}

// `debug_bounds` is recorded only with debug assertions.
#[cfg(all(test, debug_assertions))]
mod tests;
