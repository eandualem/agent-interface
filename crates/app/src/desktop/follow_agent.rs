//! Keep each open pane with its agent when Agent Interface Core places the
//! agent on another machine.
//!
//! A saved attachment names its agent and how the agent's session is reached:
//! on this machine's tmux server, or through the profile from another machine.
//! The second part is only right where the agent was when the pane was opened,
//! so a roster read that places it elsewhere saves it anew, and the open
//! terminal goes on there.

use std::collections::HashMap;

use agent_interface_model::{Attachment, Layout, Leaf, Workspace};
use agent_interface_roster::profiles::Connection;
use gpui::Context;

use super::{
    Browser, LeafIndex,
    agent_status::LiveAgents,
    pane_open::{attached_agent, in_profile, profile_attachment},
    workspace_profiles::{Registry, Route},
};
use crate::library::Library;

/// The profile through which the agent `name` is reached where the roster
/// places it, none on this machine. `None` while the roster cannot be read or
/// names no machine for it, as for a session that is no registered agent.
pub(super) fn placed(
    agents: &LiveAgents,
    name: &str,
    connection: &Connection,
) -> Option<Option<String>> {
    let (machine, local) = (agents.machine(name)?, connection.identity());
    (machine.is_remote(local) || machine.id == local.installation_id)
        .then(|| machine.remote_profile(local))
}

/// Whether `to` is the agent `from` names in `connection`'s profile, reached
/// another way.
pub(super) fn moved(from: &Attachment, to: &Attachment, connection: &Connection) -> bool {
    from.session == to.session
        && from.remote_profile != to.remote_profile
        && in_profile(from, connection)
        && in_profile(to, connection)
}

/// Whether the shown tab takes other input in `now` than in `before`, the
/// arrangement it replaces, so that the keys go back to navigation. An agent
/// that only moved is the same input: its pane goes on with it, and whoever
/// types in the tab keeps the keys.
pub(super) fn new_input(profiles: &Registry, mut before: Layout, now: &Layout) -> bool {
    let mut follow = HashMap::new();
    if let (Some(space), Some(tab)) = (before.workspace(), before.tab())
        && let Route::Bound(connection) = profiles.route(space)
    {
        let index = LeafIndex::from_layout(now);
        tab.tree.for_each_leaf(&mut |leaf| {
            if let Some(from) = &leaf.attachment
                && let Some((_, leaf)) = index.by_id.get(leaf.id.as_str())
                && let Some(to) = &leaf.attachment
                && moved(from, to, connection)
            {
                follow.insert(leaf.id.clone(), to.clone());
            }
        });
    }
    before.move_attachments(&follow);
    now.clone().retain_navigation(&before)
}

impl Browser {
    /// Save where each pane's agent runs now, for the panes whose agent the
    /// roster places elsewhere than their attachment says. Like the closing of
    /// a finished swarm's tab, it waits while the person edits or a save is
    /// under way, and the next roster read tries again. Whether it changed what
    /// the window shows.
    pub(super) fn follow_moved_agents(&mut self, cx: &mut Context<Self>) -> bool {
        if self.saving
            || self.save_failed
            || self.pending_save.is_some()
            || self.editing.is_some()
            || self.resize.is_some()
            || self.pane_drag.is_some()
            || self.moved_panes(cx).is_empty()
        {
            return false;
        }
        // Another window may have saved the same already.
        let applied = match self.library.as_ref().and_then(Library::take_update) {
            Some(update) => {
                self.apply(update);
                true
            }
            None => false,
        };
        let moved = self.moved_panes(cx);
        let Some(layout) = &self.layout else {
            return applied;
        };
        let (base, mut proposed) = layout.save_snapshot();
        if !proposed.move_attachments(&moved) {
            return applied;
        }
        self.save_in_background(base, proposed, cx);
        true
    }

    /// The attachment each moved pane needs, by pane ID.
    fn moved_panes(&self, cx: &Context<Self>) -> HashMap<String, Attachment> {
        let mut moved = HashMap::new();
        let Some(layout) = &self.layout else {
            return moved;
        };
        for space in &layout.model().workspaces {
            let Route::Bound(connection) = self.workspace_profiles.route(space) else {
                continue;
            };
            let Some(agents) = self.workspace_agents(space) else {
                continue;
            };
            for tab in &space.tabs {
                tab.tree.for_each_leaf(&mut |leaf| {
                    let Some((name, _)) = attached_agent(leaf, connection, agents) else {
                        return;
                    };
                    let Some(profile) = placed(agents, &name, connection) else {
                        return;
                    };
                    let saved = leaf.attachment.as_ref();
                    if saved.is_some_and(|saved| saved.remote_profile == profile) {
                        return;
                    }
                    if self.may_follow(space, leaf, agents, &name, cx) {
                        let to = profile_attachment(connection, name, profile);
                        moved.insert(leaf.id.clone(), to);
                    }
                });
            }
        }
        moved
    }

    /// Whether every window with a terminal for the pane `leaf`, or a note of the
    /// agent it is to open, lets it go where the roster places its agent `name`: they
    /// all share what one saves. Without either, a pane knows its agent by name alone.
    fn may_follow(
        &self,
        space: &Workspace,
        leaf: &Leaf,
        agents: &LiveAgents,
        name: &str,
        cx: &Context<Self>,
    ) -> bool {
        let allows = |browser: &Self| {
            let Some(terminal) = browser.terminals.get(&leaf.id) else {
                let noted = browser.expected_agents.get(&leaf.id);
                return noted.is_none_or(|(attachment, agent)| {
                    leaf.attachment.as_ref() != Some(attachment) || agent.may_move(agents, name)
                });
            };
            let terminal = terminal.read(cx);
            let target = &terminal.target;
            // One not drawn since an earlier move still names the old place.
            let shows = target.matches_leaf(leaf) || target.moved_to(space, leaf);
            !shows || terminal.may_move(agents, name, cx)
        };
        allows(self)
            && cx
                .windows()
                .into_iter()
                .filter_map(|window| window.downcast::<Self>()?.entity(cx).ok())
                // This one is being updated, and cannot be read through its window.
                .filter(|browser| browser.entity_id() != cx.entity_id())
                .all(|browser| allows(browser.read(cx)))
    }

    /// Point each open terminal at its pane's saved attachment once that names
    /// another way to the same agent, whichever window saved it. Before the
    /// terminals that match no saved pane are dropped, and the keys given back.
    pub(super) fn retarget_moved_panes(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else {
            return;
        };
        let revision = layout.structure_revision();
        if self
            .reconcile
            .structure_key
            .is_some_and(|(drawn, _)| drawn == revision)
        {
            return;
        }
        let index = LeafIndex::from_layout(layout.model());
        for (id, terminal) in &self.terminals {
            if let Some(&(space, leaf)) = index.by_id.get(id.as_str())
                && terminal.read(cx).target.moved_to(space, leaf)
            {
                terminal.update(cx, |terminal, cx| terminal.retarget(leaf, cx));
            }
        }
    }
}
