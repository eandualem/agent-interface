//! What the bar over an open repository has at its end: the arrows that lead
//! from one change to the next, the button that puts the files column away, and
//! the menu.

use gpui::{Context, Focusable, Window, div, prelude::*, px};

use super::{Code, file::Step, open::Opened};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    views::reader_bar,
};

mod more;

pub(super) use more::Menu;

impl Opened {
    /// Whether a step can lead to a change. It cannot where the same words stand
    /// in place of every file.
    fn has_steps(&self) -> bool {
        let says_why = self.worktree_gone || self.store_error.is_some() || self.error.is_some();
        !says_why && self.read.as_ref().is_some_and(|read| !read.rows.is_empty())
    }

    /// Whether there is nothing to read until the person has chosen a file.
    fn needs_a_file(&self) -> bool {
        self.file.is_none() && self.tree.is_some()
    }
}

impl Code {
    /// The controls of the bar: an arrow to the change before and one to the
    /// change after, as long as there are any, the button for the files column,
    /// unless that has to be there, and the menu, while there is a text. `room`
    /// is what is under the bar.
    pub(in crate::desktop::views) fn bar_controls(
        &self,
        room: &reader_bar::Room,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let controls = reader_bar::controls();
        let menu = self.menu_control(room, cx);
        let Some(open) = self.open.as_ref() else {
            return controls;
        };
        controls
            .when(open.has_steps(), |el| {
                el.child(arrow(Step::Previous, cx))
                    .child(arrow(Step::Next, cx))
            })
            .when(!open.needs_a_file(), |el| {
                el.child(files_button(self.files_away, cx))
            })
            .children(menu)
    }

    /// Whether the files column is drawn. One that was put away is there again
    /// while a file has to be chosen.
    pub(super) fn shows_files(&self) -> bool {
        !self.files_away || self.open.as_ref().is_some_and(Opened::needs_a_file)
    }

    /// The path of the open file, for the bar to name while the files column
    /// does not.
    pub(in crate::desktop::views) fn unlisted_file(&self) -> Option<String> {
        let open = self.open.as_ref().filter(|_| !self.shows_files())?;
        open.file.clone()
    }

    /// Leave the keyboard in the file after a click in the bar.
    fn focus_file(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.file.focus_handle(cx);
        window.focus(&focus, cx);
    }
}

/// An arrow that does what F7 or Shift+F7 does, from wherever the keyboard is.
fn arrow(step: Step, cx: &mut Context<Code>) -> gpui::Stateful<gpui::Div> {
    let (id, icon, words) = match step {
        Step::Previous => ("code-previous-change", "chevron-up", "Previous change"),
        Step::Next => ("code-next-change", "chevron-down", "Next change"),
    };
    button(id, icon, words).on_click(cx.listener(move |code, _, window, cx| {
        code.file.update(cx, |file, cx| file.step(step, cx));
        code.focus_file(window, cx);
    }))
}

/// Puts the files column away, or brings it back.
fn files_button(is_away: bool, cx: &mut Context<Code>) -> gpui::Stateful<gpui::Div> {
    let (icon, words) = if is_away {
        ("panel-left-open", "Show the files")
    } else {
        ("panel-left-close", "Hide the files")
    };
    button("code-files-button", icon, words).on_click(cx.listener(|code, _, window, cx| {
        code.files_away = !code.files_away;
        code.focus_file(window, cx);
        cx.notify();
    }))
}

/// A square button of the bar, an icon whose tip says what it does.
fn button(id: &'static str, icon: &str, words: &'static str) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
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
}

// `debug_bounds` is recorded only with debug assertions.
#[cfg(all(test, debug_assertions))]
mod tests;
