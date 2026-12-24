//! Delayed navigation retains the displayed workspace and connection epoch.

use super::{Browser, terminal::Expected, workspace_profiles::Route};
use agent_interface_model::Workspace;
use agent_interface_roster::profiles::ConnectionKey;
use std::{path::PathBuf, rc::Rc};

#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Origin {
    workspace: String,
    profile: Option<String>,
    connection: Option<ConnectionKey>,
    directory: Option<PathBuf>,
}

impl Origin {
    /// The ID of the workspace's profile, when it has one.
    pub fn profile(&self) -> Option<&str> {
        self.profile.as_deref()
    }
}

#[derive(Clone)]
pub(super) struct AgentTarget {
    pub origin: Origin,
    pub name: String,
    pub remote_profile: Option<String>,
    /// The registration that the roster gave the agent as its row was drawn. It is no
    /// part of whether the row still stands: Core says whose the name is by then.
    pub registration: Option<String>,
}

/// A new subscription generation follows a moved pane; queued old events expire.
#[derive(Default)]
pub(super) struct ViewEvents {
    pub subscription: Option<gpui::Subscription>,
    ticket: Option<Rc<Origin>>,
}

impl ViewEvents {
    pub fn belongs_to(&self, origin: Option<&Origin>) -> bool {
        self.ticket.as_deref() == origin
    }

    pub fn refresh(&mut self, origin: Option<Origin>) -> Option<Rc<Origin>> {
        if self.belongs_to(origin.as_ref()) {
            return None;
        }
        self.subscription = None;
        self.ticket = origin.map(Rc::new);
        self.ticket.clone()
    }

    pub fn accepts(&self, ticket: &Rc<Origin>, origin: Option<&Origin>) -> bool {
        self.ticket
            .as_ref()
            .is_some_and(|active| Rc::ptr_eq(active, ticket))
            && origin == Some(ticket.as_ref())
    }
}

impl Browser {
    /// Close only content from the displayed workspace, including its connection epoch.
    pub(super) fn close_tab_for(
        &self,
        origin: &Origin,
        tab: &str,
    ) -> Option<(
        agent_interface_store::Document,
        agent_interface_model::Layout,
    )> {
        if !self.selected_origin_is_current(Some(origin)) {
            return None;
        }
        super::close_tab_proposal(self.layout.as_ref()?, &origin.workspace, tab)
    }

    pub(super) fn close_pane_for(
        &self,
        origin: &Origin,
        tab: &str,
        pane: &agent_interface_model::Leaf,
    ) -> Option<(
        agent_interface_store::Document,
        agent_interface_model::Layout,
    )> {
        if !self.selected_origin_is_current(Some(origin)) {
            return None;
        }
        super::close_pane_proposal(self.layout.as_ref()?, &origin.workspace, tab, pane)
    }

    pub(super) fn select_workspace_origin(&mut self, origin: &Origin) -> bool {
        if self.navigation_origin(&origin.workspace).as_ref() != Some(origin) {
            return false;
        }
        self.layout
            .as_mut()
            .is_some_and(|layout| layout.navigate_mut(|m| m.choose_workspace(&origin.workspace)))
    }

    pub(super) fn selected_navigation_origin(&self) -> Option<Origin> {
        self.navigation_origin(&self.layout.as_ref()?.model().workspace()?.id)
    }

    pub(super) fn selected_origin_is_current(&self, origin: Option<&Origin>) -> bool {
        origin.is_some() && self.selected_navigation_origin().as_ref() == origin
    }

    pub(super) fn navigation_origin(&self, workspace: &str) -> Option<Origin> {
        let space = self
            .layout
            .as_ref()?
            .model()
            .workspaces
            .iter()
            .find(|s| s.id == workspace)?;
        Some(self.origin_of(space))
    }

    /// [`Self::navigation_origin`] for a workspace already at hand.
    pub(super) fn origin_of(&self, space: &Workspace) -> Origin {
        Origin {
            workspace: space.id.clone(),
            profile: space.profile_id.clone(),
            connection: match self.workspace_profiles.route(space) {
                Route::Bound(connection) => Some(connection.connection_key()),
                _ => None,
            },
            directory: self.directory.clone(),
        }
    }

    pub(super) fn pane_origin_is_current(&self, pane: &str, origin: Option<&Origin>) -> bool {
        origin.is_some() && self.pane_navigation_origin(pane).as_ref() == origin
    }

    pub(super) fn pane_navigation_origin(&self, leaf: &str) -> Option<Origin> {
        let space = self.layout.as_ref()?.model().workspace_for_pane(leaf)?;
        self.navigation_origin(&space.id)
    }

    pub(super) fn agent_target(&self, name: &str) -> Option<AgentTarget> {
        let space = self.layout.as_ref()?.model().workspace()?;
        self.agent_target_in(space, name)
    }

    fn agent_target_in(
        &self,
        space: &agent_interface_model::Workspace,
        name: &str,
    ) -> Option<AgentTarget> {
        let (remote, registration) = match self.workspace_profiles.route(space) {
            Route::Bound(connection) => {
                let agents = self.workspace_agents(space);
                let machine = agents.and_then(|agents| agents.machine(name));
                (
                    machine.and_then(|machine| machine.remote_profile(connection.identity())),
                    agents.and_then(|agents| agents.registration_id(name)),
                )
            }
            _ => (None, None),
        };
        Some(AgentTarget {
            remote_profile: remote,
            registration,
            origin: self.navigation_origin(&space.id)?,
            name: name.to_owned(),
        })
    }

    /// Check a delayed sidebar click against its original roster before navigating.
    pub(super) fn agent_target_is_current(&self, target: &AgentTarget) -> bool {
        self.layout
            .as_ref()
            .and_then(|layout| {
                layout
                    .model()
                    .workspaces
                    .iter()
                    .find(|space| space.id == target.origin.workspace)
            })
            .and_then(|space| self.agent_target_in(space, &target.name))
            .is_some_and(|now| {
                now.origin == target.origin && now.remote_profile == target.remote_profile
            })
    }

    /// Resolve the original agent row without consulting the selected profile:
    /// its pane in the original workspace, else in another workspace on the
    /// same connection.
    pub(super) fn select_agent_target(&mut self, target: &AgentTarget) -> bool {
        if self.navigation_origin(&target.origin.workspace).as_ref() != Some(&target.origin) {
            return false;
        }
        let Some(layout) = self.layout.as_ref() else {
            return false;
        };
        let model = layout.model();
        let mut spaces: Vec<_> = model
            .workspaces
            .iter()
            .filter(|space| {
                space.id == target.origin.workspace
                    || self.navigation_origin(&space.id).is_some_and(|origin| {
                        origin.connection.is_some()
                            && Origin {
                                workspace: target.origin.workspace.clone(),
                                ..origin
                            } == target.origin
                    })
            })
            .collect();
        spaces.sort_by_key(|space| space.id != target.origin.workspace);
        let destination = spaces
            .into_iter()
            .find_map(|space| self.agent_pane_in(space, target));
        let Some((workspace, tab, pane)) = destination else {
            return false;
        };
        // Even the pane it was begun from: going there leaves the draft.
        self.draft = None;
        let model = self.layout.as_mut().unwrap().model_mut();
        let chosen = model.choose_workspace(&workspace)
            && model.choose_tab(&tab)
            && model.choose_pane(&pane);
        // One not shown since the app started opens its terminal only now.
        if chosen && let Some(attachment) = model.pane().and_then(|leaf| leaf.attachment.clone()) {
            let agent = target.registration.clone().map(Expected::Registered);
            self.expect_agent(&pane, attachment, agent);
        }
        chosen
    }

    /// The agent's pane in `space`, in its selected tab first.
    fn agent_pane_in(
        &self,
        space: &agent_interface_model::Workspace,
        target: &AgentTarget,
    ) -> Option<(String, String, String)> {
        match self.workspace_profiles.route(space) {
            Route::Bound(connection) => {
                let mut tabs: Vec<_> = space.tabs.iter().collect();
                tabs.sort_by_key(|tab| tab.id != space.selected);
                tabs.into_iter().find_map(|tab| {
                    tab.tree
                        .leaves()
                        .into_iter()
                        .find(|leaf| {
                            leaf.attachment.as_ref().is_some_and(|attachment| {
                                attachment.remote_profile == target.remote_profile
                                    && attachment.session == target.name
                                    && attachment.source_socket.as_deref().is_none_or(|path| {
                                        std::path::Path::new(path) == connection.tmux_socket()
                                    })
                            })
                        })
                        .map(|leaf| (space.id.clone(), tab.id.clone(), leaf.id.clone()))
                })
            }
            // A workspace without a profile has no agents.
            Route::Standalone | Route::Unavailable => None,
        }
    }

    /// A stale Jump row cannot select a replacement workspace or pane.
    pub(super) fn select_navigation(
        &mut self,
        origin: &Origin,
        tab: &str,
        pane: Option<&str>,
    ) -> bool {
        if self.navigation_origin(&origin.workspace).as_ref() != Some(origin) {
            return false;
        }
        let Some(layout) = &mut self.layout else {
            return false;
        };
        let valid = layout
            .model()
            .workspaces
            .iter()
            .find(|space| space.id == origin.workspace)
            .and_then(|space| space.tabs.iter().find(|candidate| candidate.id == tab))
            .is_some_and(|tab| {
                pane.is_none_or(|id| tab.tree.leaves().iter().any(|leaf| leaf.id == id))
            });
        if !valid {
            return false;
        }
        let selected = layout.navigate_mut(|model| {
            model.choose_workspace(&origin.workspace)
                && model.choose_tab(tab)
                && pane.is_none_or(|pane| model.choose_pane(pane))
        });
        // Going anywhere, even back to the tab it was begun from, leaves a
        // new tab or pane that is still choosing.
        self.draft = None;
        selected
    }
}
