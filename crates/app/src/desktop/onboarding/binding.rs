//! A new profile's guide waits for the workspace window to save its binding.

use super::{NeedsChoice, Onboarding, ui};
use crate::desktop::Browser;
use gpui::{AnyElement, App, Context, SharedString, prelude::*};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Binding {
    Pending,
    Failed,
}

impl Browser {
    /// Only this guide's binding. Other failed edits belong to the window,
    /// and a joined profile has its own wait and retry.
    fn guide_binding(&self, cx: &App) -> Option<Binding> {
        let (setup, _) = self.onboarding.as_ref()?;
        let (flow, _) = setup.read(cx).flow.as_ref()?;
        let profile = flow.read(cx).connected_profile()?;
        // A queued binding waits only for work still in flight. It has no
        // save of its own to retry if the read or another edit fails.
        if (self.loading || self.saving)
            && self
                .first_bind
                .as_ref()
                .is_some_and(|bind| bind.item.profile_id == profile)
        {
            return Some(Binding::Pending);
        }
        let (_, _, item, _) = self.pending_profile.as_ref()?;
        (item.profile_id == profile).then_some(if self.save_failed {
            Binding::Failed
        } else {
            Binding::Pending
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
