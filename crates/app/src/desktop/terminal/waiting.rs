//! Remote terminals whose access ended away from the profile's home. That may
//! mean that the home is stopping, and an open could then cost this machine its
//! place in the profile. So the next open is a person's, whichever pane, window
//! or connection shows the terminal by then.

use gpui::{App, Context, Global};
use std::collections::HashSet;

use super::{LiveTerminal, Target};
use crate::view::remote::ACCESS_ENDED;

/// Each by its profile's ID and its session, which outlast a pane and a
/// connection. Kept while the app runs.
#[derive(Default)]
struct Waiting(HashSet<(String, String)>);

impl Global for Waiting {}

impl Target {
    fn remote_terminal(&self) -> Option<(String, String)> {
        let attachment = self.leaf.attachment.as_ref()?;
        let profile = attachment.remote_profile.clone()?;
        Some((profile, attachment.session.clone()))
    }

    /// Its access ended, and only a person opens it again.
    pub(super) fn leave_to_a_person(&self, cx: &mut App) {
        if let Some(terminal) = self.remote_terminal() {
            cx.default_global::<Waiting>().0.insert(terminal);
        }
    }

    /// A person asked for it. That it opened is not enough: the home may have
    /// granted an open already on its way, and begun to stop since.
    pub(super) fn wait_no_more(&self, cx: &mut App) {
        if let Some(terminal) = self.remote_terminal() {
            cx.default_global::<Waiting>().0.remove(&terminal);
        }
    }

    fn waits(&self, cx: &App) -> bool {
        self.remote_terminal().is_some_and(|terminal| {
            cx.try_global::<Waiting>()
                .is_some_and(|waiting| waiting.0.contains(&terminal))
        })
    }
}

impl LiveTerminal {
    /// Whether its terminal waits for a person. The pane then says why.
    pub(super) fn waits_for_a_person(&mut self, cx: &mut Context<Self>) -> bool {
        let waits = self.target.waits(cx);
        if waits {
            self.error = Some(ACCESS_ENDED.into());
            self.error_is_end = true;
            self.remote_retry = false;
            self.remote_restarting = false;
            self.awaited = false;
            self.refresh_on_reopen = false;
            self.sync_reconnect_task(cx);
            cx.notify();
        }
        waits
    }
}
