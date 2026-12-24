//! The keys once Pro's banner no longer asks for a one-time code.
//!
//! Its field goes as the sign-in ends, often while the rest of a code is still
//! being typed. The panel would pass that on to a terminal that connects or to
//! a finder. A field that is no longer drawn keeps it, but then no shortcut
//! reaches the window either, which hears keys only through what it draws. So
//! the keys wait on a focus of their own, which is always drawn and takes no
//! typing, until the person chooses something: a shortcut goes on from the
//! panel, and a press moves the keys as it does from anywhere else. What happens
//! by itself, such as an agent that is up, takes them neither from the field nor
//! from there.

use gpui::{Context, Div, Window, div, prelude::*};

use super::{Browser, pro};

impl Browser {
    /// Take the keys from the code's field once the banner doesn't draw it.
    pub(super) fn hold_code_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let left = self
            .pro_code
            .as_ref()
            .is_some_and(|code| code.read(cx).focus.is_focused(window));
        if left && !pro::asks_for_code(cx) {
            let focus = self.ended_code.get_or_insert_with(|| cx.focus_handle());
            window.focus(focus, cx);
        }
    }

    /// What holds those keys, to be drawn wherever the window's keys are heard.
    pub(super) fn ended_code_keys(&self) -> Option<Div> {
        let focus = self.ended_code.as_ref()?;
        Some(div().absolute().track_focus(focus))
    }

    /// Whether a code has the keys: its field in the banner, or what holds
    /// them after it. Nothing else may be given them unasked.
    pub(super) fn code_has_keys(&self, window: &Window, cx: &gpui::App) -> bool {
        self.pro_code
            .as_ref()
            .is_some_and(|code| code.read(cx).focus.is_focused(window))
            || self.ended_code_has_keys(window)
    }

    /// A shortcut was pressed: it acts as from the panel.
    pub(super) fn leave_ended_code(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ended_code_has_keys(window)
            && let Some(focus) = &self.navigation
        {
            window.focus(focus, cx);
        }
    }

    fn ended_code_has_keys(&self, window: &Window) -> bool {
        self.ended_code
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window))
    }
}
