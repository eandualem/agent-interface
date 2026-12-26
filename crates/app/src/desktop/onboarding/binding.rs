//! A new profile's guide waits for the workspace window to save its binding.

use super::{NeedsChoice, Onboarding, ui};
use crate::desktop::Browser;
use gpui::{AnyElement, App, Context, SharedString, div, prelude::*};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Binding {
    Saving,
    Failed,
}

impl Browser {
    /// Only this guide's binding. Other failed edits belong to the window,
    /// and a joined profile has its own wait and retry.
    fn guide_binding(&self, cx: &App) -> Option<Binding> {
        let (_, _, item, _) = self.pending_profile.as_ref()?;
        let (setup, _) = self.onboarding.as_ref()?;
        let (flow, _) = setup.read(cx).flow.as_ref()?;
        let profile = flow.read(cx).connected_profile()?;
        (item.profile_id == profile).then_some(if self.save_failed {
            Binding::Failed
        } else {
            Binding::Saving
        })
    }

    /// After profile reconciliation, a saved binding has left pending_profile.
    pub(in crate::desktop) fn sync_guide_binding(&self, cx: &mut Context<Self>) {
        let Some((setup, _)) = &self.onboarding else {
            return;
        };
        let binding = self.guide_binding(cx);
        if setup.read(cx).binding != binding {
            setup.update(cx, |view, cx| {
                view.binding = binding;
                cx.notify();
            });
        }
    }

    pub(in crate::desktop) fn retry_guide_binding(&mut self, cx: &mut Context<Self>) {
        if self.guide_binding(cx) == Some(Binding::Failed) {
            // Retry the same layout and connection, without asking Core again.
            self.save(cx);
        }
    }
}

impl Onboarding {
    pub(super) fn binding_screen(
        main: Option<NeedsChoice>,
        cx: &mut Context<Self>,
    ) -> (SharedString, SharedString, AnyElement) {
        if main.is_none() {
            let body = div()
                .w_full()
                .flex()
                .justify_center()
                .child(ui::sending_spinner("binding"));
            return (
                "Saving your workspace…".into(),
                "".into(),
                body.into_any_element(),
            );
        }
        let again = ui::setup_button("bind-again", "Try again", true, false)
            .debug_selector(|| "bind-again".into());
        let body = ui::setup_card(Self::main_button(again, main, cx)).child(
            ui::setup_actions().justify_end().child(
                ui::text_action("bind-skip", "Skip for now")
                    // Leave the proposal with the window's Retry saving and Discard.
                    .on_click(cx.listener(|view, _, _, cx| view.leave(cx))),
            ),
        );
        (
            "Your workspace couldn’t be saved".into(),
            "Your profile is ready. Check that you can write to the library, then try again."
                .into(),
            body.into_any_element(),
        )
    }
}
