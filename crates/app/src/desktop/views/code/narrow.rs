//! Where the files column is: beside the code or, in a narrow pane, over it.
//!
//! A narrow pane begins without the column, and what the person chose for a wide
//! one does not count there. Opened from the bar, it lies over the code, which
//! keeps its place and its line breaks under it, until a file is chosen.

use gpui::{Context, Div, MouseButton, div, prelude::*, px};

use super::{Code, open::Opened};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// The least of the code that stays free beside the column, to click on.
const FREE: f32 = 40.0;

impl Code {
    /// Whether the files column is drawn, wherever it is. One that is away is there
    /// again, beside the code, while a file has to be chosen.
    pub(super) fn shows_files(&self) -> bool {
        let is_there = if self.width.slim() {
            self.files_over
        } else {
            !self.files_away
        };
        is_there || self.open.as_ref().is_some_and(Opened::needs_a_file)
    }

    /// Whether it lies over the code.
    pub(super) fn has_files_over(&self) -> bool {
        let can_be_over = self.open.as_ref().is_some_and(|open| !open.needs_a_file());
        can_be_over && self.width.slim() && self.files_over
    }

    /// Put the column away or bring it back, in a pane as wide as this one.
    pub(super) fn toggle_files(&mut self, cx: &mut Context<Self>) {
        let choice = if self.width.slim() {
            &mut self.files_over
        } else {
            &mut self.files_away
        };
        *choice = !*choice;
        self.close_menu(cx);
        cx.notify();
    }

    /// Close the column over the code. Whether it was there.
    pub(super) fn close_files_over(&mut self, cx: &mut Context<Self>) -> bool {
        let was_over = self.has_files_over();
        self.files_over = false;
        if was_over {
            cx.notify();
        }
        was_over
    }

    /// Close what lies over the code, for Escape: the menu, else the column. While
    /// the key is held it closes no second one. Whether there was anything.
    pub(super) fn close_top(&mut self, is_held: bool, cx: &mut Context<Self>) -> bool {
        if is_held {
            return self.has_menu(cx) || self.has_files_over();
        }
        self.close_menu(cx) || self.close_files_over(cx)
    }

    /// In a wide pane nothing is left of what was open in a narrow one, nor the
    /// menu of a name that is no longer in the bar.
    pub(super) fn follow_width(&mut self) {
        self.files_over &= self.width.slim();
        if self.shows_files() {
            self.menu.leave_names();
        }
    }

    /// The column over the code and, under it, what takes the press beside it, so
    /// that this only closes the column.
    pub(super) fn laid_over(&self, column: Div, cx: &mut Context<Self>) -> [Div; 2] {
        let beside = div().absolute().inset_0().occlude().on_mouse_down(
            MouseButton::Left,
            cx.listener(|code, _, window, cx| {
                code.close_files_over(cx);
                code.focus_file(window, cx);
                // Else the list, which all this is in, takes the keyboard.
                window.prevent_default();
            }),
        );
        let width = tokens().size.list_side.min(self.width.get() - FREE);
        let column = column
            .absolute()
            .top_0()
            .left_0()
            .w(px(width))
            .bg(colors().surface)
            .shadow(ui::popover_shadow())
            .occlude();
        [beside, column]
    }
}
