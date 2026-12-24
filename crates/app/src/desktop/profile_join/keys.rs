//! The page by keyboard alone, as first run shows it. In Settings it stays as it
//! is.

use super::{Pane, Stage};
use crate::desktop::{name::NameField, pro::Feature};
use gpui::{Context, Entity, KeyDownEvent, Window};

impl Pane {
    /// Tab reaches `field` in first run.
    pub(super) fn field_stop(&self, field: &Entity<NameField>, cx: &mut Context<Self>) {
        if self.first_run {
            field.update(cx, |field, _| {
                field.focus = field.focus.clone().tab_stop(true);
            });
        }
    }

    /// After a stage changed, the page takes the keys what it drew before had:
    /// a field or button of that stage is gone. Settings over it keeps its own.
    pub(super) fn keep_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.turned) {
            return;
        }
        if window.focused(cx).is_none() || self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
    }

    /// Enter presses the stage's main button while the page itself has the keys.
    pub(super) fn main_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.first_run
            || event.keystroke.key != "enter"
            || event.keystroke.modifiers.modified()
            || !self.focus.is_focused(window)
        {
            return;
        }
        match &self.stage {
            Stage::Asking => self.start_code(cx),
            Stage::Joining { .. } if !self.busy && !self.cancelling => self.ask(cx),
            Stage::Joined { .. } if self.waits => self.go_on(cx),
            // The card has several, which Tab reaches.
            Stage::Ended {
                pro: Some(Feature::SecondProfile),
                ..
            }
            | Stage::Joining { .. }
            | Stage::Joined { .. }
            | Stage::Waiting(_) => return,
            Stage::Ended {
                pro: None,
                root: None,
                ..
            } => self.start_over(cx),
            Stage::Ended { .. } => self.again(cx),
        }
        cx.stop_propagation();
    }
}
