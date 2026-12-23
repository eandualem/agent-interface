//! A pane whose agent the roster places on another machine, or lists running
//! again: the terminal goes on there, from its last screen.

use agent_interface_model::{Leaf, Workspace};
use gpui::Context;

use super::{LiveTerminal, Retry, Target};
use crate::desktop::{agent_status::LiveAgents, follow_agent::placed, pane_open::in_profile};

impl Target {
    /// Whether `leaf` of `space` is this pane with the same agent of its
    /// profile, reached another way.
    pub fn moved_to(&self, space: &Workspace, leaf: &Leaf) -> bool {
        let (Some(connection), Some(from), Some(to)) =
            (&self.connection, &self.leaf.attachment, &leaf.attachment)
        else {
            return false;
        };
        self.profile_matches(space)
            && self.leaf.id == leaf.id
            && leaf.runs_terminal()
            && from.session == to.session
            && from.remote_profile != to.remote_profile
            && in_profile(from, connection)
            && in_profile(to, connection)
    }
}

impl LiveTerminal {
    /// Whether the session this pane attached is still there.
    pub(super) fn attached(&self, cx: &gpui::App) -> bool {
        self.view.is_some() && !self.client_gone(cx)
    }

    /// Whether the roster's agent `name` is the one this pane was attached to,
    /// not another registered under its name since. True while the pane or the
    /// roster does not know the registration.
    fn is_own(&self, agents: &LiveAgents, name: &str) -> bool {
        self.registration.as_ref().is_none_or(|own| {
            agents
                .registration_id(name)
                .is_none_or(|listed| listed == *own)
        })
    }

    /// Whether the pane may go where the roster places its agent `name` now. A
    /// session it still shows is never taken away; the first roster read after
    /// its end decides.
    pub fn may_move(&self, agents: &LiveAgents, name: &str, cx: &gpui::App) -> bool {
        !self.connecting && !self.attached(cx) && self.is_own(agents, name)
    }

    /// Follow one roster read that says whether the agent `name` is `offline`.
    /// The first since the pane's session ended that lists it running where
    /// this pane reaches it opens a remote pane again.
    pub(super) fn follow_agent(
        &mut self,
        agents: &LiveAgents,
        name: &str,
        offline: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some(connection), Some(attachment)) =
            (&self.target.connection, &self.target.leaf.attachment)
        else {
            return;
        };
        let here = placed(agents, name, connection)
            .map(|profile| profile == attachment.remote_profile);
        if here == Some(true) && self.attached(cx) {
            self.registration = agents.registration_id(name);
        }
        let running = !offline && here != Some(false) && self.is_own(agents, name);
        if running == self.running {
            return;
        }
        self.running = running;
        self.awaited = running;
        // Its own restart opens it again by itself.
        if running && self.remote_restarting && !self.restarts.under_way() {
            self.error = None;
            self.error_is_end = false;
            self.retry = Retry::default();
            self.start(cx);
            self.redraw(cx);
        }
    }

    /// Go on with the same agent where `leaf`, this pane, reaches it now. The
    /// last screen and what was said of it stay until its next session opens.
    pub fn retarget(&mut self, leaf: &Leaf, cx: &mut Context<Self>) {
        // An open begun for the old place must not install its session.
        self.task = None;
        self.closed = None;
        self.connecting = false;
        self.switching = false;
        self.target.leaf = leaf.clone();
        // What belonged to the old session.
        self.windows.clear();
        self.selected_window = None;
        self.socket = None;
        self.access = None;
        self.default_size = None;
        self.launch_result = None;
        self.launch_result_agent = None;
        self.retry = Retry::default();
        self.running = false;
        self.awaited = false;
        self.remote_retry = false;
        // Its session ended as an agent's process exits on another machine.
        self.remote_restarting = self.target.remote().is_some();
        if let Some(view) = &self.view {
            view.update(cx, |view, _| view.suspend_input());
        }
        if self.attached(cx) {
            self.restarts.disconnected();
        }
        self.start(cx);
        self.redraw(cx);
    }
}
