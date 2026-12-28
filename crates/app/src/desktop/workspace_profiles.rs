//! Per-workspace lookup ownership. A stored ID never authorizes I/O by itself.

#[cfg(test)]
mod restoration_tests;

mod removed;

pub(super) use removed::{being_removed, profile_removed, removal_began, removal_ended};

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use agent_interface_model::{Layout, Workspace};
use agent_interface_roster::profiles::{self as roster, Connection, home_move::HomeAway};

use super::{Browser, agent_status, onboarding::SetUpFrom, profile_picker};
use crate::profiles::{
    Client, Error,
    selection::{Attempt, Completion, Selection},
};
use gpui::{Context, Entity, SharedString, Window, prelude::*};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Owner {
    Standalone,
    Bound(agent_interface_roster::profiles::ConnectionKey),
}

#[derive(Default)]
pub(super) struct Registry {
    entries: HashMap<String, Entry>,
    /// Display names by profile id, from verified selections.
    names: HashMap<String, String>,
    /// Monotonic revision bumped on every route/binding mutation.
    revision: u64,
}

struct Entry {
    profile_id: String,
    selection: Selection,
    result: Option<Result<Connection, Error>>,
    /// The service's sentence on why it does not serve the profile.
    reason: Option<String>,
    /// What Core says of the profile's home, when that moves or has moved.
    away: Option<HomeAway>,
    /// Since when Core gives no answer after it said that the home moves.
    unanswered: Option<Instant>,
    /// Whether to look the profile up again, with `result` shown meanwhile.
    again: bool,
}

/// How long a lookup may fail after Core said that the home moves: its service
/// restarts at the end of that. Then the failure stands, as any other does.
const RESTART: Duration = Duration::from_secs(30);
/// Between lookups meanwhile.
const RESTARTING: Duration = Duration::from_secs(2);

impl Entry {
    fn new(profile_id: String, result: Option<Result<Connection, Error>>) -> Self {
        Self {
            profile_id,
            selection: Selection::default(),
            result,
            reason: None,
            away: None,
            unanswered: None,
            again: false,
        }
    }

    /// When Core said to ask again, while the profile's home moves.
    fn moving(&self) -> Option<Duration> {
        match self.result {
            Some(Err(Error::Profile(roster::Error::HomeMoving { retry_after }))) => {
                Some(Duration::from_secs(retry_after))
            }
            _ => None,
        }
    }

    fn settle(
        &mut self,
        result: Result<Connection, Error>,
        reason: Option<String>,
        away: Option<HomeAway>,
        locked: bool,
        now: Instant,
    ) {
        self.again = false;
        let starting = !locked && result.as_ref().is_err_and(restarting);
        if self.moving().is_some() && starting {
            let since = *self.unanswered.get_or_insert(now);
            if now.duration_since(since) < RESTART {
                return;
            }
        }
        self.unanswered = None;
        self.result = Some(result);
        self.reason = reason;
        self.away = away;
    }
}

/// Whether a lookup can fail so only because Core's service stops or starts. For a
/// while after a move it can list the profile as failed, and tries again itself.
fn restarting(error: &Error) -> bool {
    matches!(
        error,
        Error::NotRunning
            | Error::CommandFailed
            | Error::TimedOut
            | Error::Profile(
                roster::Error::Unavailable
                    | roster::Error::BindingMismatch
                    | roster::Error::NotReady
            )
    )
}

pub(super) enum Route<'a> {
    /// A workspace without a profile: no Agent Interface Core; it holds terminals.
    Standalone,
    Bound(&'a Connection),
    Unavailable,
}

impl Route<'_> {
    /// Who owns a workspace routed so; none while its profile is unavailable.
    pub(super) fn owner(&self) -> Option<Owner> {
        match self {
            Route::Standalone => Some(Owner::Standalone),
            Route::Bound(connection) => Some(Owner::Bound(connection.connection_key())),
            Route::Unavailable => None,
        }
    }
}

pub(super) struct Work {
    workspace: String,
    attempt: Attempt,
}

pub(super) struct Finished {
    workspace: String,
    completion: Completion,
}

impl Work {
    pub fn run(self) -> Finished {
        Finished {
            workspace: self.workspace,
            completion: self.attempt.run(),
        }
    }
}

impl Registry {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Re-resolve only workspaces still using the superseded verified instance.
    pub fn expire_connection(&mut self, key: &agent_interface_roster::profiles::ConnectionKey) {
        let before = self.entries.len();
        self.entries.retain(|_, entry| {
            !entry
                .result
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|c| c.connection_key() == *key)
        });
        if self.entries.len() != before {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Whether any workspace in this window is still bound to `key`.
    pub fn has_connection(&self, key: &agent_interface_roster::profiles::ConnectionKey) -> bool {
        self.entries.values().any(|entry| {
            entry
                .result
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|c| c.connection_key() == *key)
        })
    }

    /// New native windows share successful snapshots, never a selected-profile pointer.
    pub fn inherit(&self) -> Self {
        Self {
            entries: self
                .entries
                .iter()
                .map(|(id, entry)| {
                    (
                        id.clone(),
                        Entry::new(
                            entry.profile_id.clone(),
                            entry.result.clone().filter(|result| result.is_ok()),
                        ),
                    )
                })
                .collect(),
            names: self.names.clone(),
            revision: self.revision,
        }
    }
    /// Reconcile every workspace, not just the currently selected one.
    /// At most two read/handshake attempts run concurrently per native window.
    pub fn reconcile(&mut self, layout: &Layout, client: Option<&Client>) -> Vec<Work> {
        let before = self.entries.len();
        self.entries.retain(|id, entry| {
            layout.workspaces.iter().any(|space| {
                &space.id == id && space.profile_id.as_deref() == Some(&entry.profile_id)
            })
        });
        let mut changed = self.entries.len() != before;
        for space in &layout.workspaces {
            let Some(profile_id) = &space.profile_id else {
                continue;
            };
            if let std::collections::hash_map::Entry::Vacant(slot) =
                self.entries.entry(space.id.clone())
            {
                slot.insert(Entry::new(profile_id.clone(), None));
                changed = true;
            }
        }
        let Some(client) = client else {
            if changed {
                self.revision = self.revision.wrapping_add(1);
            }
            return Vec::new();
        };
        let mut running = self
            .entries
            .values()
            .filter(|entry| entry.selection.pending().is_some())
            .count();
        let mut work = Vec::new();
        // Workspaces on a profile already being connected wait for that
        // attempt, which `accept` hands to them.
        let mut connecting: HashSet<String> = self
            .entries
            .values()
            .filter_map(|entry| entry.selection.pending().map(str::to_owned))
            .collect();
        // Saved order makes startup deterministic; an unsuccessful read waits
        // for explicit retry instead of continuously probing the provider.
        for space in &layout.workspaces {
            if running >= 2 {
                break;
            }
            let Some(entry) = self.entries.get_mut(&space.id) else {
                continue;
            };
            if (entry.result.is_some() && !entry.again)
                || entry.selection.pending().is_some()
                || connecting.contains(&entry.profile_id)
            {
                continue;
            }
            match entry.selection.begin(client, &entry.profile_id) {
                Ok(attempt) => {
                    running += 1;
                    connecting.insert(entry.profile_id.clone());
                    work.push(Work {
                        workspace: space.id.clone(),
                        attempt,
                    });
                }
                Err(error) => {
                    entry.result = Some(Err(error));
                    changed = true;
                }
            }
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
        work
    }

    pub fn accept(&mut self, finished: Finished) -> bool {
        let Some(entry) = self.entries.get_mut(&finished.workspace) else {
            return false;
        };
        let reason = finished.completion.reason().map(str::to_owned);
        let away = finished.completion.away().cloned();
        let locked = finished.completion.locked();
        let Some(result) = entry.selection.accept(finished.completion) else {
            return false;
        };
        let profile_id = entry.profile_id.clone();
        if let Ok(selected) = &result {
            self.names.insert(
                selected.item().profile_id.clone(),
                selected.item().display_name.clone(),
            );
        }
        let result = result.map(|selected| self.shared(selected.connection().clone()));
        // Workspaces that waited for this attempt take its outcome, so a
        // failure waits for an explicit retry there too.
        let now = Instant::now();
        for (id, entry) in &mut self.entries {
            if entry.profile_id == profile_id
                && (*id == finished.workspace
                    || (entry.result.is_none() || entry.moving().is_some())
                        && entry.selection.pending().is_none())
            {
                entry.settle(result.clone(), reason.clone(), away.clone(), locked, now);
            }
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// The connection another workspace holds for the same snapshot, if any,
    /// so that workspaces on one profile share a connection: one roster
    /// poller, and tabs can move between them.
    fn shared(&self, connection: Connection) -> Connection {
        self.entries
            .values()
            .filter_map(|entry| entry.result.as_ref()?.as_ref().ok())
            .find(|held| held.same_snapshot(&connection))
            .cloned()
            .unwrap_or(connection)
    }

    /// Remember a profile's display name for the panel.
    pub fn remember_name(&mut self, item: &agent_interface_roster::profiles::Item) {
        self.names
            .insert(item.profile_id.clone(), item.display_name.clone());
    }

    /// A bound workspace's profile name, once a selection has reported it.
    pub fn profile_name(&self, space: &Workspace) -> Option<&str> {
        self.names
            .get(space.profile_id.as_ref()?)
            .map(String::as_str)
    }

    /// Install a picker result only after that exact workspace binding is saved.
    pub fn bind(&mut self, space: &Workspace, connection: Connection) -> bool {
        if space.profile_id.as_deref() != Some(&connection.identity().profile_id) {
            return false;
        }
        let connection = self.shared(connection);
        self.entries.insert(
            space.id.clone(),
            Entry::new(
                connection.identity().profile_id.clone(),
                Some(Ok(connection)),
            ),
        );
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn route(&self, space: &Workspace) -> Route<'_> {
        let Some(profile_id) = &space.profile_id else {
            return Route::Standalone;
        };
        match self
            .entries
            .get(&space.id)
            .filter(|entry| &entry.profile_id == profile_id)
            .and_then(|entry| entry.result.as_ref())
        {
            Some(Ok(connection)) => Route::Bound(connection),
            _ => Route::Unavailable,
        }
    }

    /// Moving a retained tab may not change its authenticated authority.
    pub fn can_transfer(&self, source: &Workspace, destination: &Workspace) -> bool {
        match (self.route(source), self.route(destination)) {
            (Route::Standalone, Route::Standalone) => true,
            (Route::Bound(a), Route::Bound(b)) => a.connection_key() == b.connection_key(),
            _ => false,
        }
    }

    /// Why the service does not serve the saved profile, as it said it.
    pub fn reason(&self, space: &Workspace) -> Option<&str> {
        let entry = self
            .entries
            .get(&space.id)
            .filter(|entry| space.profile_id.as_ref() == Some(&entry.profile_id))?;
        entry.result.as_ref()?.as_ref().err()?;
        entry.reason.as_deref()
    }

    /// What Core says of the home of a saved profile that can't be opened because
    /// that moves or has moved.
    pub fn away(&self, space: &Workspace) -> Option<&HomeAway> {
        self.failure(space)?;
        self.entries.get(&space.id)?.away.as_ref()
    }

    /// The profile of `workspace` and in how long to look it up again, while its
    /// home moves. That goes by every workspace on the profile: the lookup that
    /// ended may have failed for its own while another still waits for the home.
    /// Every other failure waits for the person.
    pub fn ask_again_in(&self, workspace: &str) -> Option<(String, Duration)> {
        let profile_id = &self.entries.get(workspace)?.profile_id;
        let waits = self
            .entries
            .values()
            .filter(|entry| entry.profile_id == *profile_id)
            .filter_map(|entry| Some((entry.moving()?, entry.unanswered)))
            .map(|(wait, unanswered)| unanswered.map_or(wait, |_| RESTARTING));
        Some((profile_id.clone(), waits.min()?))
    }

    /// Look `profile_id` up again where its home moves; what is shown stays.
    pub fn ask_again(&mut self, profile_id: &str) {
        for entry in self.entries.values_mut() {
            entry.again |= entry.profile_id == profile_id && entry.moving().is_some();
        }
    }

    /// The saved connection's failure; `None` while it is still being attempted.
    pub fn failure(&self, space: &Workspace) -> Option<&Error> {
        self.entries
            .get(&space.id)
            .filter(|entry| space.profile_id.as_ref() == Some(&entry.profile_id))?
            .result
            .as_ref()?
            .as_ref()
            .err()
    }

    /// Retrying affects this workspace only. Retained panes still own their old
    /// connection until desktop reconciliation explicitly closes those panes.
    pub fn retry(&mut self, space: &Workspace) {
        if self.entries.remove(&space.id).is_some() {
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

impl Browser {
    /// The workspace holding `pane`: the shown one for a draft's pane.
    pub(super) fn pane_workspace(&self, pane: &str) -> Option<&Workspace> {
        let model = self.layout.as_ref()?.model();
        match self.draft_pane(pane) {
            Some(_) => model.workspace(),
            None => model.workspace_for_pane(pane),
        }
    }

    pub(super) fn pane_connection(&self, pane: &str) -> Result<Option<Connection>, ()> {
        let space = self.pane_workspace(pane).ok_or(())?;
        match self.workspace_profiles.route(space) {
            Route::Standalone => Ok(None),
            Route::Bound(connection) => Ok(Some(connection.clone())),
            Route::Unavailable => Err(()),
        }
    }

    pub(super) fn pane_owner(&self, pane: &str) -> Option<Owner> {
        let space = self.pane_workspace(pane)?;
        self.workspace_owner(space)
    }

    pub(super) fn workspace_owner(&self, space: &Workspace) -> Option<Owner> {
        self.workspace_profiles.route(space).owner()
    }

    pub(super) fn workspace_agents(&self, space: &Workspace) -> Option<&agent_status::LiveAgents> {
        match self.workspace_profiles.route(space) {
            Route::Standalone => None,
            Route::Bound(connection) => self
                .workspace_rosters
                .get(&space.id)
                .filter(|(key, _)| *key == connection.connection_key())
                .map(|(_, agents)| agents),
            Route::Unavailable => None,
        }
    }

    /// The saved folders of this window's panes, where a Document's code may
    /// be checked out.
    pub(super) fn workspace_folders(&self) -> Vec<std::path::PathBuf> {
        let Some(layout) = &self.layout else {
            return Vec::new();
        };
        let mut folders: Vec<std::path::PathBuf> = Vec::new();
        for space in &layout.model().workspaces {
            for tab in &space.tabs {
                tab.tree.for_each_leaf(&mut |leaf| {
                    if let Some(cwd) = leaf.cwd.as_deref()
                        && cwd != "/"
                    {
                        let folder = std::path::PathBuf::from(cwd);
                        if !folders.contains(&folder) {
                            folders.push(folder);
                        }
                    }
                });
            }
        }
        folders
    }

    pub(super) fn active_agents(&self) -> Option<&agent_status::LiveAgents> {
        self.workspace_agents(self.layout.as_ref()?.model().workspace()?)
    }

    /// Whether the selected workspace's connection state replaces its panes.
    pub(super) fn profile_content_unavailable(&self) -> bool {
        self.layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .is_some_and(|space| {
                space.profile_id.is_some()
                    && matches!(self.workspace_profiles.route(space), Route::Unavailable)
            })
    }

    /// Why the selected workspace has no connection. `None` while still connecting.
    pub(super) fn profile_failure(&self) -> Option<SharedString> {
        if matches!(self.profile_client, Some(Err(_))) {
            return Some("Agent Interface Core could not be found on this computer.".into());
        }
        let space = self.layout.as_ref()?.model().workspace()?;
        self.workspace_profiles
            .failure(space)
            .map(profile_picker::message)
    }

    /// The service's own sentence on why it does not serve the selected
    /// workspace's profile, when it gave one.
    pub(super) fn profile_reason(&self) -> Option<String> {
        let space = self.layout.as_ref()?.model().workspace()?;
        self.workspace_profiles.reason(space).map(str::to_owned)
    }

    /// Show a session setup left waiting, in that profile's workspace, `own`
    /// before any other, or open Usage › Accounts when setup asks to sign in.
    pub(super) fn open_from_setup(
        &mut self,
        open: super::profile_management::Open,
        own: Option<String>,
        label: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use super::profile_management::Open;
        enum Target {
            Session(String),
            Usage,
        }
        // Whether first run asked travels with the request, so another
        // request never answers for it.
        let first_run = std::mem::take(&mut self.first_open);
        let Some(Ok(client)) = &self.profile_client else {
            if first_run {
                self.first_run_opened(Err("The profile could not be reached. Try again."), cx);
            }
            return;
        };
        let client = client.clone();
        let generation = self.library_generation;
        self.profile_picker = None;
        let work = cx.background_executor().spawn(async move {
            let live = || true;
            let unavailable = "The profile could not be reached. Try again.";
            let profile_id = match &open {
                Open::Agent { profile_id, .. }
                | Open::SignIn { profile_id }
                | Open::Shell { profile_id, .. } => profile_id.clone(),
            };
            let profile = client.show(&profile_id, &live).map_err(|_| unavailable)?;
            // Agent Interface Core serves no profile locked without Pro.
            if profile.item().state == agent_interface_roster::profiles::State::Locked {
                return Err(agent_interface_roster::pro::Feature::InactiveProfile.needs_pro());
            }
            let target = match open {
                Open::Agent { name, .. } => Target::Session(name),
                // Started and checked by the sign-in pane on the same profile.
                Open::Shell { session, .. } => Target::Session(session),
                Open::SignIn { .. } => Target::Usage,
            };
            let label = label
                .filter(|label| !label.trim().is_empty())
                .unwrap_or_else(|| profile.item().display_name.clone());
            Ok::<_, &'static str>((target, profile_id, label))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |browser, window, cx| {
                // Another library opened meanwhile: this one was not asked.
                if browser.library_generation != generation {
                    return;
                }
                let opened = match result {
                    Ok((Target::Session(session), profile_id, label)) => {
                        if browser.open_setup_agent(
                            &session,
                            &profile_id,
                            own.as_deref(),
                            &label,
                            first_run,
                            window,
                            cx,
                        ) {
                            Ok(())
                        } else {
                            Err("Couldn't open it in a workspace. Try again.")
                        }
                    }
                    Ok((Target::Usage, profile_id, label)) => {
                        browser.profile_flow = None;
                        browser.open_profile_usage(
                            &profile_id,
                            &label,
                            super::views::UsageTab::Accounts,
                            window,
                            cx,
                        );
                        Ok(())
                    }
                    Err(error) => Err(error),
                };
                if !first_run {
                    if let Err(error) = opened {
                        browser.save_notice = Some(error.into());
                    }
                } else if let Some(opened) = browser.first_open_answer(opened) {
                    browser.first_run_opened(opened, cx);
                    if let Err(error) = opened {
                        browser.save_notice = Some(error.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn keyboard_pane(&self) -> Option<&agent_interface_model::Leaf> {
        if self.profile_content_unavailable() {
            return None;
        }
        // A draft's finder takes the keys while it is open.
        match &self.draft {
            Some(draft) => Some(&draft.leaf),
            None => self.layout.as_ref()?.model().pane(),
        }
    }

    /// Drop what belongs to a connection that its workspace no longer has. The
    /// terminals dropped, by pane ID: only they know which agent they showed.
    pub(super) fn retire_profile_panes(
        &mut self,
    ) -> Vec<(String, gpui::Entity<super::LiveTerminal>)> {
        let key = (
            self.layout.as_ref().map(|l| l.structure_revision()),
            self.workspace_profiles.revision(),
        );
        if self.reconcile.retire_key == Some(key) {
            return Vec::new();
        }
        let mut owners = HashMap::new();
        let mut changed = Vec::new();
        let mut binding_changed = false;
        for space in self
            .layout
            .iter()
            .flat_map(|layout| &layout.model().workspaces)
        {
            let owner = self.workspace_owner(space);
            for tab in &space.tabs {
                tab.tree.for_each_leaf(&mut |leaf| {
                    if self
                        .pane_owners
                        .get(&leaf.id)
                        .is_some_and(|old| Some(old) != owner.as_ref())
                    {
                        changed.push(leaf.id.clone());
                        binding_changed |= self
                            .binding_report
                            .as_ref()
                            .is_some_and(|(id, _)| id == &space.id);
                    }
                    match &owner {
                        Some(owner) => {
                            owners.insert(leaf.id.clone(), owner.clone());
                        }
                        // Without its profile, a pane holds no browser: one
                        // placed by a save that landed after the profile
                        // went is never shown under another.
                        None => {
                            self.browser_panes.remove(&leaf.id);
                        }
                    }
                });
            }
        }
        for id in &changed {
            self.invalidate_profile_pane(id);
            // A browser shown for its old owner is not its new owner's.
            self.browser_panes.remove(id);
        }
        let kept =
            |id: &String| self.pane_owners.get(id) == owners.get(id) && owners.contains_key(id);
        let retired = self.terminals.extract_if(|id, _| !kept(id)).collect();
        self.window_choices
            .retain(|id, _| self.pane_owners.get(id) == owners.get(id) && owners.contains_key(id));
        self.views
            .retain(|id, _| self.pane_owners.get(id) == owners.get(id) && owners.contains_key(id));
        // A draft's finder is not saved: it goes with its draft, which goes
        // once its workspace's connection changes.
        let draft = self.draft.as_ref().map(|draft| draft.leaf.id.as_str());
        self.new_panes.retain(|id, _| {
            draft == Some(id.as_str())
                || self.pane_owners.get(id) == owners.get(id) && owners.contains_key(id)
        });
        self.pane_owners = owners;
        self.reconcile.retire_key = Some(key);
        if !changed.is_empty() {
            let closed = "The workspace binding changed. Existing panes were closed.";
            // The shells that a workspace just given a profile left running.
            let report = self
                .binding_report
                .take_if(|_| binding_changed)
                .map(|(_, report)| report);
            self.save_notice = Some(match report {
                Some(report) => format!("{closed} {report}"),
                None => closed.into(),
            });
        }
        retired
    }

    pub(super) fn invalidate_profile_pane(&mut self, pane: &str) {
        let focused = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().pane())
            .is_some_and(|leaf| leaf.id == pane);
        let choosing = self
            .chooser
            .as_ref()
            .is_some_and(|chooser| chooser.destination.pane == pane);
        if choosing {
            self.chooser = None;
        }
        self.reset_focus |= focused || choosing;
    }

    /// Use a client found elsewhere, such as Settings, when this window has none.
    pub(super) fn use_profile_client(&mut self, client: Client) {
        if !matches!(self.profile_client, Some(Ok(_))) {
            self.profile_client = Some(Ok(client));
        }
    }

    pub(super) fn refresh_profiles(&mut self, cx: &mut Context<Self>) {
        let needed = self.profile_picker_requested
            || self.layout.as_ref().is_some_and(|layout| {
                layout
                    .model()
                    .workspaces
                    .iter()
                    .any(|space| space.profile_id.is_some())
            });
        if needed && self.profile_client.is_none() && !self.profile_client_loading {
            self.profile_client_loading = true;
            let work = cx
                .background_executor()
                .spawn(async { super::onboarding::probe::profile_client() });
            cx.spawn(async move |this, cx| {
                let client = work.await.ok_or(());
                let _ = this.update(cx, |browser, cx| {
                    browser.profile_client_loading = false;
                    browser.profile_client = Some(client);
                    cx.notify();
                });
            })
            .detach();
        }
        if !self.saving
            && !self.save_failed
            && let Some((id, connection, item, name)) = self.pending_profile.take()
        {
            let Some(layout) = &self.layout else { return };
            match layout
                .model()
                .workspaces
                .iter()
                .find(|space| space.id == id)
            {
                Some(space)
                    if space.profile_id.as_deref() == Some(&connection.identity().profile_id) =>
                {
                    self.workspace_profiles.remember_name(&item);
                    self.workspace_profiles.bind(space, connection);
                }
                // A conflicting save dropped the new workspace, or kept it
                // without this profile (first run reuses a workspace): make it again.
                _ => {
                    self.bind_workspace(item, connection, &name, cx);
                    return;
                }
            }
        }
        let Some(layout) = &self.layout else { return };
        let work = self.workspace_profiles.reconcile(
            layout.model(),
            self.profile_client
                .as_ref()
                .and_then(|client| client.as_ref().ok()),
        );
        for work in work {
            let work = cx.background_executor().spawn(async move { work.run() });
            cx.spawn(async move |this, cx| {
                let finished = work.await;
                let _ = this.update(cx, |browser, cx| {
                    // Apply any binding changes before accepting a delayed lookup.
                    if let Some(layout) = &browser.layout {
                        browser.workspace_profiles.reconcile(layout.model(), None);
                    }
                    let workspace = finished.workspace.clone();
                    browser.workspace_profiles.accept(finished);
                    browser.follow_home(&workspace, cx);
                    cx.notify();
                });
            })
            .detach();
        }
        let ready: Vec<_> = layout
            .model()
            .workspaces
            .iter()
            .filter_map(|space| match self.workspace_profiles.route(space) {
                Route::Bound(connection) => Some((space.id.clone(), connection.clone())),
                _ => None,
            })
            .collect();
        self.workspace_rosters.retain(|id, (key, _)| {
            ready.iter().any(|(workspace, connection)| {
                workspace == id && *key == connection.connection_key()
            })
        });
        self.peer_inboxes.retain(|id, (key, _, _)| {
            ready
                .iter()
                .any(|(workspace, c)| workspace == id && c.connection_key() == *key)
        });
        self.join_requests.retain(|id, (key, _, _)| {
            ready
                .iter()
                .any(|(workspace, c)| workspace == id && c.connection_key() == *key)
        });
        self.command_requests.retain(|id, (key, _, _)| {
            ready
                .iter()
                .any(|(workspace, c)| workspace == id && c.connection_key() == *key)
        });
        self.site_requests.retain(|id, (key, _, _)| {
            ready
                .iter()
                .any(|(workspace, c)| workspace == id && c.connection_key() == *key)
        });
        for (id, connection) in ready {
            self.join_requests.entry(id.clone()).or_insert_with(|| {
                let requests = super::join_requests::Requests::shared(&connection, cx);
                // A hidden window draws them when shown.
                let watch = cx.observe(&requests, |browser, _, cx| {
                    if !browser.window_hidden {
                        cx.notify();
                    }
                });
                (connection.connection_key(), requests, watch)
            });
            self.command_requests.entry(id.clone()).or_insert_with(|| {
                let requests = super::command_requests::CommandRequests::shared(&connection, cx);
                let watch = cx.observe(&requests, |browser, _, cx| {
                    if !browser.window_hidden {
                        cx.notify();
                    }
                });
                (connection.connection_key(), requests, watch)
            });
            self.site_requests.entry(id.clone()).or_insert_with(|| {
                let requests = super::site_requests::SiteRequests::shared(&connection, cx);
                // A hidden window draws them when shown, but stops watching
                // a hold that ended, or whose browser went to the person, now.
                let watch = cx.observe(&requests, |browser, _, cx| {
                    browser.end_let_go_browsers(cx);
                    browser.follow_handovers(cx);
                    if !browser.window_hidden {
                        cx.notify();
                    }
                });
                (connection.connection_key(), requests, watch)
            });
            self.peer_inboxes.entry(id.clone()).or_insert_with(|| {
                let inbox = super::peer_inbox::Inbox::shared(&connection, cx);
                // The window draws the summary and whether it failed; a
                // read that changes neither, such as a connection's
                // history, is for the Connections pane alone.
                let mut drawn = None;
                let watch = cx.observe(&inbox, move |browser, inbox, cx| {
                    let inbox = inbox.read(cx);
                    let now = (
                        inbox.summary.clone(),
                        inbox.error.is_some(),
                        inbox.not_answering(),
                    );
                    // A hidden window draws it when shown.
                    if drawn.as_ref() != Some(&now) {
                        drawn = Some(now);
                        if !browser.window_hidden {
                            cx.notify();
                        }
                    }
                });
                (connection.connection_key(), inbox, watch)
            });
            if !self.workspace_rosters.contains_key(&id)
                && let Some(agents) = agent_status::start_bound(connection.clone(), cx)
            {
                self.workspace_rosters
                    .insert(id, (connection.connection_key(), agents));
            }
        }
        if self.roster_updates.is_none() && cx.has_global::<agent_status::Sources>() {
            self.roster_updates =
                Some(cx.observe_global::<agent_status::Sources>(|browser, cx| {
                    browser.follow_restarts(cx);
                    browser.follow_agent_stop();
                    let moved = browser.follow_moved_agents(cx);
                    let closed = browser.close_finished_swarm_tabs(cx);
                    let changed = browser.drawn_rosters != browser.roster_revisions();
                    // A hidden window draws them when it shows.
                    if (changed || moved || closed) && !browser.window_hidden {
                        cx.notify();
                    }
                }));
        }
    }

    /// The roster of each workspace here, by its source, and its revision.
    pub(super) fn roster_revisions(&self) -> HashMap<String, (u64, u64)> {
        self.workspace_rosters
            .iter()
            .map(|(id, (_, agents))| (id.clone(), (agents.source_id(), agents.revision())))
            .collect()
    }

    /// A delayed retry may only reset the unavailable workspace it displayed.
    pub(super) fn retry_profile_origin(
        &mut self,
        origin: Option<&super::navigation_origin::Origin>,
    ) -> bool {
        if !self.selected_origin_is_current(origin) || !self.profile_content_unavailable() {
            return false;
        }
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return false;
        };
        self.workspace_profiles.retry(space);
        if matches!(self.profile_client, Some(Err(_))) {
            self.profile_client = None;
        }
        self.reset_focus = true;
        true
    }

    pub(super) fn retry_profile(
        &mut self,
        origin: Option<&super::navigation_origin::Origin>,
        cx: &mut Context<Self>,
    ) {
        if let Some(update) = self
            .library
            .as_ref()
            .and_then(crate::library::Library::take_update)
        {
            self.apply(update);
        }
        if self.retry_profile_origin(origin) {
            cx.notify();
        }
    }

    pub(super) fn request_profile_workspace(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.save_failed || self.layout.is_none() {
            return;
        }
        self.close_menus();
        // Explicit user intent starts another attempt after discovery failed.
        // Ordinary background refreshes retain the failure to avoid retry loops.
        if matches!(self.profile_client, Some(Err(_))) {
            self.profile_client = None;
        }
        self.profile_picker_requested = true;
        self.refresh_profiles(cx);
        cx.notify();
    }

    pub(super) fn show_requested_profile_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.profile_picker_requested {
            return;
        }
        let Some(client) = &self.profile_client else {
            return;
        };
        self.profile_picker_requested = false;
        // The workspace whose profile is chosen, with the profile it had then.
        let change = match self.profile_change.take() {
            Some(id) => {
                let Some(space) = self.layout.as_ref().and_then(|layout| {
                    layout
                        .model()
                        .workspaces
                        .iter()
                        .find(|space| space.id == id)
                }) else {
                    return;
                };
                Some((
                    space.id.clone(),
                    space.profile_id.clone(),
                    space.name.clone(),
                ))
            }
            None => None,
        };
        let Ok(client) = client else {
            if change.is_some() {
                self.save_notice =
                    Some("Agent Interface Core could not be found on this computer.".into());
                return;
            }
            // Without Agent Interface Core the name is typed in place, as it always was.
            self.begin_workspace(window, cx);
            return;
        };
        let client = client.clone();
        let title = change.as_ref().map(|(_, _, name)| name.clone());
        let picker = cx.new(|cx| profile_picker::ProfilePicker::new(client, title, window, cx));
        window.focus(&picker.read(cx).focus_handle(cx), cx);
        let events = cx.subscribe_in(
            &picker,
            window,
            move |browser, picker, choice, window, cx| {
                if !browser
                    .profile_picker
                    .as_ref()
                    .is_some_and(|(active, _)| active == picker)
                {
                    return;
                }
                // Every choice retires the popover, including when a concurrent
                // save prevents its handoff.
                browser.profile_picker = None;
                if let Some(focus) = &browser.navigation {
                    window.focus(focus, cx);
                }
                match choice {
                    profile_picker::Choice::Cancel => {}
                    profile_picker::Choice::SetUpCore { name } => {
                        let from = match &change {
                            Some((id, _, _)) => SetUpFrom::ProfileFor { id: id.clone() },
                            None => SetUpFrom::NewWorkspace { name: name.clone() },
                        };
                        browser.set_up_core(from, window, cx);
                    }
                    profile_picker::Choice::Selected { selected, name } => match &change {
                        Some((id, profile, _)) => browser.change_profile(
                            id,
                            profile.as_deref(),
                            &selected.item().profile_id,
                            Some((selected.item(), selected.connection())),
                            cx,
                        ),
                        None => browser.bind_new_workspace(selected, name, cx),
                    },
                    profile_picker::Choice::NewProfile { name } => {
                        browser.open_profile_flow(name.clone(), window, cx);
                    }
                    profile_picker::Choice::Plain { name } => {
                        if !browser.saving
                            && !browser.save_failed
                            && let Some(layout) = &browser.layout
                            && let Some(proposal) = super::workspace::create(layout, name)
                        {
                            browser.creation_from =
                                Some(super::layout_edit::Selection::capture(layout.model()));
                            browser.pending_save = Some(proposal);
                            browser.save(cx);
                        }
                    }
                }
                cx.notify();
            },
        );
        self.profile_picker = Some((picker, events));
    }

    /// Choose a profile for the selected workspace, which has none or cannot
    /// reach its own. Changing a profile that answers is not offered.
    pub(super) fn request_profile_change(
        &mut self,
        origin: Option<&super::navigation_origin::Origin>,
        cx: &mut Context<Self>,
    ) {
        if !self.selected_origin_is_current(origin) {
            return;
        }
        let Some(id) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .map(|space| space.id.clone())
        else {
            return;
        };
        self.request_profile_workspace(cx);
        if self.profile_picker_requested {
            self.profile_change = Some(id);
        }
    }

    /// Bind workspace `id`, which had `previous` as its profile, to `profile`,
    /// keeping its tabs and panes. `reached` is that profile once verified; one
    /// that wasn't is looked up by the workspace, as any saved one. A workspace
    /// without a profile keeps each attached session on its server. A missing
    /// profile's panes stay as they are: an attachment without a server follows
    /// the new profile.
    fn change_profile(
        &mut self,
        id: &str,
        previous: Option<&str>,
        profile: &str,
        reached: Option<(&agent_interface_roster::profiles::Item, &Connection)>,
        cx: &mut Context<Self>,
    ) {
        const CHANGED: &str = "The workspace changed. Choose its profile again.";
        if self.saving || self.save_failed {
            self.save_notice = Some(CHANGED.into());
            return;
        }
        let Some(layout) = &self.layout else {
            return;
        };
        // Its own profile answers again: it goes on with the connection just
        // verified, or with the one it has if that is no other.
        if let Some((item, connection)) = reached
            && previous == Some(profile)
        {
            match layout
                .model()
                .workspaces
                .iter()
                .find(|space| space.id == id && space.profile_id.as_deref() == previous)
            {
                Some(space) => {
                    self.workspace_profiles.remember_name(item);
                    let connection = connection.clone();
                    self.workspace_profiles.bind(space, connection);
                }
                None => self.save_notice = Some(CHANGED.into()),
            }
            return;
        }
        let (base, mut proposed) = layout.save_snapshot();
        let (id, previous) = (id.to_owned(), previous.map(str::to_owned));
        let workspace = id.clone();
        let profile = profile.to_owned();
        let server = reached.map(|(_, connection)| connection.tmux_socket().to_owned());
        let directory = self.directory.clone();
        // Its sessions without a server are on this window's.
        let source = self.source.clone().and_then(Result::ok);
        let generation = self.library_generation;
        if let Some((item, _)) = reached {
            self.workspace_profiles.remember_name(item);
        }
        // Reading the library's shells is I/O.
        let work = cx.background_executor().spawn(async move {
            let space = rebind(&mut proposed, &id, previous.as_deref(), &profile)
                .ok_or(CHANGED.to_owned())?;
            let mut shells = Vec::new();
            if space.profile_id.is_none() {
                let directory = crate::library::library_directory(directory.as_deref())
                    .map_err(|error| error.to_string())?;
                let source = source.ok_or("This window's tmux server could not be found.")?;
                let binding = crate::adoption::Binding::new(&profile, server.as_deref(), &source)?;
                shells = binding.apply(space, &directory)?;
            }
            Ok::<_, String>((base, proposed, shells))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |browser, cx| {
                if browser.library_generation != generation {
                    return;
                }
                match result {
                    Ok(_) if browser.saving || browser.save_failed => {
                        browser.save_notice = Some(CHANGED.into());
                        browser.first_bind_dropped("Its workspace changed meanwhile.", cx);
                    }
                    Ok((base, proposed, shells)) => {
                        browser.pending_save = Some((base, proposed));
                        browser.save(cx);
                        // Shells it showed keep running: how to list them is
                        // said when its panes close.
                        browser.binding_report =
                            shells_left(&shells).map(|report| (workspace.clone(), report));
                    }
                    Err(error) => {
                        browser.first_bind_dropped(&error, cx);
                        browser.save_notice = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Make a workspace called `name`, or after the profile when empty, bound
    /// to a verified profile.
    fn bind_new_workspace(
        &mut self,
        selected: &crate::profiles::selection::Selected,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        self.bind_workspace(
            selected.item().clone(),
            selected.connection().clone(),
            name,
            cx,
        );
    }

    /// A save in progress, or one waiting for Retry or Discard, delays the
    /// binding instead of dropping it.
    pub(super) fn bind_workspace(
        &mut self,
        item: agent_interface_roster::profiles::Item,
        connection: Connection,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            self.bind_after_save = Some((item, connection, name.to_owned()));
            return;
        }
        let Some(layout) = &self.layout else {
            return;
        };
        let label = if name.trim().is_empty() {
            item.display_name.as_str()
        } else {
            name.trim()
        };
        let Some((base, proposed)) = super::workspace::create_profile(layout, label) else {
            return;
        };
        self.propose_binding(base, proposed, item, connection, name, cx);
    }

    /// Save `proposed` with its selected workspace bound to the profile.
    fn propose_binding(
        &mut self,
        base: agent_interface_store::Document,
        mut proposed: agent_interface_model::Layout,
        item: agent_interface_roster::profiles::Item,
        connection: Connection,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = &self.layout else {
            return;
        };
        let selected_id = proposed.selected.clone();
        let space = proposed
            .workspaces
            .iter_mut()
            .find(|space| space.id == selected_id)
            .expect("created workspace");
        space.profile_id = Some(item.profile_id.clone());
        if let Some((flow, _)) = &self.profile_flow {
            flow.update(cx, |flow, _| {
                flow.workspace_proposed(&item.profile_id, &space.id, layout.model())
            });
        }
        self.pending_profile = Some((space.id.clone(), connection, item.clone(), name.to_owned()));
        self.creation_from = Some(super::layout_edit::Selection::capture(layout.model()));
        self.pending_save = Some((base, proposed));
        self.save(cx);
    }

    /// Show New profile's steps in the content area, for a workspace called `name`.
    pub(super) fn open_profile_flow(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.onboarding.is_some() {
            return;
        }
        let Some(Ok(client)) = &self.profile_client else {
            return;
        };
        let (client, directory) = (client.clone(), self.directory.clone());
        let home = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .map(|space| space.id.clone());
        let flow = cx.new(|cx| {
            super::profile_management::flow::Flow::new(client, directory, name, home, window, cx)
        });
        self.attach_profile_flow(flow, window, cx);
    }

    /// Show the guide that starts the first agent of `profile`: over the
    /// workspace shown when it is that profile's, else its first one, else over
    /// the one shown, whatever that is on.
    pub(super) fn open_orchestrator(
        &mut self,
        profile: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.onboarding.is_some() || self.go_to_profile_flow(cx) {
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        let of = |space: &&Workspace| space.profile_id.as_deref() == Some(profile);
        let model = layout.model();
        let own = model
            .workspace()
            .filter(of)
            .or_else(|| model.workspaces.iter().find(of))
            .cloned();
        if let Some(space) = &own {
            layout.navigate_mut(|model| model.choose_workspace(&space.id));
            // The agent opens there: one that failed to connect tries again.
            if self.workspace_profiles.failure(space).is_some() {
                self.workspace_profiles.retry(space);
            }
            cx.notify();
        }
        let Some(Ok(client)) = &self.profile_client else {
            return;
        };
        let connection =
            own.as_ref()
                .and_then(|space| match self.workspace_profiles.route(space) {
                    Route::Bound(connection) => Some(connection.clone()),
                    _ => None,
                });
        let (client, shown_by) = (client.clone(), client.clone());
        let (directory, profile_id) = (self.directory.clone(), profile.to_owned());
        let place = self.orchestrator_place();
        let work = cx.background_executor().spawn(async move {
            let profile = client.show(&profile_id, &|| true).ok()?;
            let connection = match connection {
                Some(connection) => connection,
                None => profile.connect().ok()?,
            };
            let library =
                crate::library::location::create_library_directory(directory.as_deref()).ok()?;
            Some((profile, connection, library))
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = work.await;
            let _ = this.update_in(cx, |browser, window, cx| {
                // The person went on meanwhile, or pressed twice.
                if browser.onboarding.is_some()
                    || browser.orchestrator_place() != place
                    || browser.go_to_profile_flow(cx)
                {
                    return;
                }
                let Some((profile, connection, library)) = read else {
                    browser.save_notice =
                        Some("The profile could not be reached. Try again.".into());
                    cx.notify();
                    return;
                };
                let Some(layout) = &browser.layout else {
                    return;
                };
                let home = layout.model().selected.clone();
                let flow = cx.new(|cx| {
                    let (directory, name) = (browser.directory.clone(), String::new());
                    let mut flow = super::profile_management::flow::Flow::new(
                        shown_by,
                        directory,
                        name,
                        Some(home.clone()),
                        window,
                        cx,
                    );
                    let profile_id = profile.item().profile_id.clone();
                    flow.guide_for(profile, connection, library, cx);
                    // The profile's own workspace: it goes once that is on another.
                    if own.is_some() {
                        flow.workspace_proposed(&profile_id, &home, layout.model());
                    }
                    flow
                });
                browser.attach_profile_flow(flow, window, cx);
            });
        })
        .detach();
    }

    /// The library and the workspace shown, by ID and profile, but not whether
    /// that is connected: one just chosen may connect at any moment.
    fn orchestrator_place(&self) -> Option<(u64, String, Option<String>)> {
        let space = self.layout.as_ref()?.model().workspace()?;
        let (id, profile) = (space.id.clone(), space.profile_id.clone());
        Some((self.library_generation, id, profile))
    }

    /// Go to New profile or a guide open in this window, to go on with it as it
    /// was left. False while none shows in any workspace.
    fn go_to_profile_flow(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some((flow, _)), Some(layout)) = (&self.profile_flow, &self.layout) else {
            return false;
        };
        let flow = flow.read(cx);
        let mut spaces = layout.model().workspaces.iter();
        let Some(origin) = spaces
            .find(|space| flow.shows_in(space))
            .map(|space| self.origin_of(space))
        else {
            return false;
        };
        self.select_workspace_origin(&origin);
        cx.notify();
        true
    }

    /// Show first run over this window: the scene, what this computer needs,
    /// then the first profile and its guide. Only one default-library window
    /// may run onboarding at a time so concurrent flows cannot clobber global
    /// setup progress.
    pub(super) fn start_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let genuine_first_run = !super::settings::Settings::current().setup_done;
        self.open_onboarding(genuine_first_run, None, window, cx);
    }

    /// Set up Agent Interface Core, in Settings, Profiles.
    pub(super) fn start_core_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_up_core(SetUpFrom::Settings, window, cx);
    }

    /// Show Core's setup without treating the window as a fresh first run
    /// (preserving existing workspaces). Where Core has a profile after all, it
    /// goes back to where it was asked `from`.
    fn set_up_core(&mut self, from: SetUpFrom, window: &mut Window, cx: &mut Context<Self>) {
        self.open_onboarding(false, Some(from), window, cx);
    }

    /// Setup found a profile there is: show what it was asked from again, which
    /// reads the profiles anew.
    fn back_from_setup(&mut self, from: SetUpFrom, window: &mut Window, cx: &mut Context<Self>) {
        let name = match from {
            SetUpFrom::Settings => return super::settings_window::show_profiles(cx),
            SetUpFrom::ProfileFor { id } => {
                self.request_profile_workspace(cx);
                if self.profile_picker_requested {
                    self.profile_change = Some(id);
                }
                return;
            }
            SetUpFrom::NewWorkspace { name } => name,
        };
        self.request_profile_workspace(cx);
        // The popover that led here had a client, so it shows at once.
        self.show_requested_profile_picker(window, cx);
        if let Some((picker, _)) = &self.profile_picker {
            picker.update(cx, |picker, cx| picker.type_name(&name, cx));
        }
    }

    fn open_onboarding(
        &mut self,
        first_run: bool,
        from: Option<SetUpFrom>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.onboarding.is_some() {
            return;
        }
        if self.directory.is_none() && focus_existing_default_onboarding(window, cx) {
            return;
        }
        let directory = self.directory.clone();
        let onboarding = cx.new(|cx| {
            let mut setup = super::onboarding::Onboarding::new(directory, window, cx);
            if let Some(from) = from {
                setup.asked_from(from);
            }
            setup
        });
        self.attach_onboarding(onboarding, first_run, window, cx);
    }

    /// For an existing user upgrading from a pre-0.5.0 release, check in the
    /// background whether Agent Interface Core is already running; if the Core
    /// CLI is installed but not yet initialized, open the Core setup flow while
    /// preserving all existing preferences and workspace layouts.
    pub(super) fn check_core_upgrade_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        let generation = self.library_generation;
        let expected_directory = self.directory.clone();
        cx.spawn(async move |browser, cx| {
            let probe = cx
                .background_executor()
                .spawn(async { super::onboarding::probe::Probe::run() })
                .await;
            let prefs = super::settings::Settings::current();
            if !super::onboarding::needs_core_setup(&prefs) {
                return;
            }
            match super::onboarding::core_upgrade_action(&probe, prefs.setup_profile.is_some()) {
                super::onboarding::CoreUpgradeAction::AlreadyRunning => {
                    if super::onboarding::needs_core_setup(&super::settings::Settings::current()) {
                        super::onboarding::mark_core_ready();
                    }
                }
                super::onboarding::CoreUpgradeAction::StartSetup => {
                    let _ = handle.update(cx, |_, window, cx| {
                        let _ = browser.update(cx, |browser, cx| {
                            if super::onboarding::needs_core_setup(
                                &super::settings::Settings::current(),
                            ) && browser.library_generation == generation
                                && browser.directory == expected_directory
                                && browser.onboarding.is_none()
                            {
                                if browser.has_upgrade_blocking_overlay(window, cx) {
                                    // Do not steal keyboard focus behind Settings,
                                    // a keyed quick view, or an open popover; recheck
                                    // Core readiness once they close.
                                    browser.deferred_upgrade_onboarding = Some(generation);
                                } else if !(browser.directory.is_none()
                                    && has_other_default_onboarding(window, cx))
                                {
                                    let directory = browser.directory.clone();
                                    let onboarding = cx.new(|cx| {
                                        super::onboarding::Onboarding::new_from_probe(
                                            directory, probe, window, cx,
                                        )
                                    });
                                    browser.attach_onboarding(onboarding, false, window, cx);
                                }
                            }
                        });
                    });
                }
                super::onboarding::CoreUpgradeAction::Skip => {}
            }
        })
        .detach();
    }

    /// Whether an overlay, popover, active profile flow, chooser, user-opened
    /// draft, focused new-pane finder, pending picker, or inline rename editor
    /// is currently active so delayed upgrade onboarding should wait.
    fn has_upgrade_blocking_overlay(&self, window: &Window, cx: &gpui::App) -> bool {
        let blocking_draft = self.draft.is_some() && !self.first_tab();
        let focused_finder = self
            .new_panes
            .values()
            .any(|(chooser, _)| chooser.read(cx).has_keys(window, cx));
        self.settings.is_some()
            || self.quick.keyed()
            || self.profile_flow.is_some()
            || self.chooser.is_some()
            || blocking_draft
            || focused_finder
            || self.profile_picker.is_some()
            || self.profile_picker_requested
            || self.editing.is_some()
            || self.peer_edit.is_some()
            || self.jump.is_some()
            || self.icon_picker
            || self.tab_menu.is_some()
            || self.agent_menu.is_some()
            || self.peer_menu.is_some()
            || self.account_menu.is_some()
            || self.presence_menu.is_some()
            || self.workspace_menu
    }

    /// Re-run a deferred upgrade setup check once Settings and popovers have
    /// closed, so Core readiness is verified afresh (e.g. after joining a
    /// profile inside Settings).
    pub(super) fn maybe_start_deferred_upgrade_onboarding(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_upgrade_blocking_overlay(window, cx) {
            return;
        }
        let Some(generation) = self.deferred_upgrade_onboarding.take() else {
            return;
        };
        if self.library_generation == generation
            && self.directory.is_none()
            && self.onboarding.is_none()
            && super::onboarding::needs_core_setup(&super::settings::Settings::current())
        {
            self.check_core_upgrade_setup(window, cx);
        }
    }

    #[cfg(test)]
    pub(super) fn start_onboarding_with_probe(
        &mut self,
        probe: super::onboarding::probe::Probe,
        reduce_motion: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let directory = self.directory.clone();
        let onboarding = cx.new(|cx| {
            super::onboarding::Onboarding::new_with_probe(
                directory,
                probe,
                reduce_motion,
                window,
                cx,
            )
        });
        self.attach_onboarding(onboarding, true, window, cx);
    }

    fn attach_onboarding(
        &mut self,
        onboarding: Entity<super::onboarding::Onboarding>,
        first_run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.onboarding_first_run = first_run;
        let events = cx.subscribe_in(&onboarding, window, |browser, setup, event, window, cx| {
            use super::onboarding::Event;
            match event {
                Event::Bind(bind) => {
                    if !browser.adopt_first_profile(bind, cx) {
                        browser.first_bind = Some((**bind).clone());
                    }
                }
                Event::RetryBind => browser.retry_guide_binding(cx),
                Event::Open(open) => {
                    browser.first_open = true;
                    browser.open_from_setup(open.clone(), None, Some(String::new()), window, cx);
                }
                Event::Skip | Event::Terminal => {
                    // Only genuine first run seeds a starting tab; skipping
                    // upgrade or Settings recovery preserves any existing empty
                    // workspace unchanged.
                    let empty = browser
                        .layout
                        .as_ref()
                        .is_some_and(|layout| layout.model().tab().is_none());
                    if browser.onboarding_first_run && empty {
                        if matches!(event, Event::Terminal) {
                            browser.open_first_terminal(window, cx);
                        } else {
                            let creation = browser.creation_target();
                            browser.create_from(
                                super::layout_edit::Create::Tab,
                                creation.as_ref(),
                                window,
                                cx,
                            );
                        }
                    }
                }
                Event::Done => {
                    browser.onboarding = None;
                    browser.onboarding_first_run = false;
                    if let Some(from) = setup.update(cx, |setup, _| setup.take_back()) {
                        browser.back_from_setup(from, window, cx);
                    }
                    let selected_id = browser.keyboard_pane().map(|leaf| leaf.id.clone());
                    // Drop stale terminal focus requests for panes no longer selected.
                    // The first terminal's pane is selected once its save lands.
                    if let Some(id) = browser.terminal_to_focus.as_deref()
                        && selected_id.as_deref() != Some(id)
                        && browser
                            .shell_after_save
                            .as_ref()
                            .is_none_or(|leaf| leaf.id != id)
                    {
                        browser.terminal_to_focus = None;
                    }
                    // Defer focus restoration until the emitting onboarding entity has
                    // been dropped so `window.focused(cx)` reflects any surviving focus
                    // (e.g. a guide terminal) rather than the closing onboarding form.
                    cx.defer_in(window, |browser, window, cx| {
                        if window.focused(cx).is_none() {
                            let selected_id = browser.keyboard_pane().map(|leaf| leaf.id.clone());
                            let focused = browser
                                .terminal_to_focus
                                .as_ref()
                                .filter(|id| {
                                    !browser.has_upgrade_blocking_overlay(window, cx)
                                        && selected_id.as_deref() == Some(id.as_str())
                                })
                                .and_then(|id| browser.terminals.get(id).cloned())
                                .is_some_and(|terminal| {
                                    terminal.update(cx, |terminal, cx| {
                                        terminal.focus_terminal(window, cx)
                                    })
                                });
                            if focused {
                                browser.terminal_to_focus = None;
                            } else if let Some(focus) = &browser.navigation {
                                window.focus(focus, cx);
                            }
                        }
                    });
                }
            }
            cx.notify();
        });
        self.onboarding = Some((onboarding, events));
        cx.notify();
    }

    /// Tell first run whether the pane it asked for opened.
    fn first_run_opened(&mut self, opened: Result<(), &'static str>, cx: &mut Context<Self>) {
        if let Some((onboarding, _)) = &self.onboarding {
            onboarding.update(cx, |onboarding, cx| onboarding.opened(opened, cx));
        }
    }

    /// What first run hears now about a pane it asked for. A pane queued to
    /// save is not open yet: a conflict or a failure drops that edit, so the
    /// answer comes when the save ends, and nothing said meanwhile replaces it.
    fn first_open_answer(
        &mut self,
        opened: Result<(), &'static str>,
    ) -> Option<Result<(), &'static str>> {
        if self.first_open_saving {
            return None;
        }
        if opened.is_ok() && self.saving {
            self.first_open_saving = true;
            return None;
        }
        Some(opened)
    }

    /// The save holding first run's guide pane ended, keeping the pane or not.
    pub(super) fn first_open_saved(&mut self, kept: bool, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.first_open_saving) {
            return;
        }
        let opened = kept
            .then_some(())
            .ok_or("Couldn't open it in a workspace. Try again.");
        self.first_run_opened(opened, cx);
    }

    /// Give New profile a workspace to show in until its profile has one: it
    /// has none when it was opened before this window's library loaded, and the
    /// one it was opened from may be deleted. It takes the one shown, and in
    /// the second case the keys with it. Runs before anything drawn asks where
    /// it shows.
    pub(super) fn home_profile_flow(&mut self, cx: &mut Context<Self>) {
        let Some((flow, _)) = &self.profile_flow else {
            return;
        };
        let Some(model) = self.layout.as_ref().map(|layout| layout.model()) else {
            return;
        };
        let Some(shown) = model.workspace() else {
            return;
        };
        let current = flow.read(cx);
        if !current.at_home() {
            return;
        }
        let deleted = current
            .home
            .as_ref()
            .is_some_and(|home| model.workspaces.iter().all(|space| space.id != *home));
        if deleted || current.home.is_none() {
            let home = shown.id.clone();
            flow.update(cx, |flow, _| flow.home = Some(home));
            self.reset_focus |= deleted;
        }
    }

    /// First run made the person's first profile: bind the library's
    /// untouched starting workspace (or else a new one) to it. Returns false
    /// while this window's library is still loading, to be asked again.
    pub(super) fn adopt_first_profile(
        &mut self,
        bind: &super::onboarding::FirstBind,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.layout.is_none() || self.saving || self.save_failed {
            return false;
        }
        self.use_profile_client(bind.client.clone());
        // Carrying on after a restart: the workspace bound before is reused.
        let bound = self.layout.as_ref().and_then(|layout| {
            layout
                .model()
                .workspaces
                .iter()
                .find(|space| space.profile_id.as_deref() == Some(bind.item.profile_id.as_str()))
                .cloned()
        });
        if let Some(space) = bound {
            self.workspace_profiles
                .bind(&space, bind.connection.clone());
            cx.notify();
            return true;
        }
        // One a removed profile left here keeps its tabs for this one.
        let profile = &bind.item.profile_id;
        if let Some(id) = self.left_workspace(profile) {
            let reached = Some((&bind.item, &bind.connection));
            self.open_in_unbound(&id, profile, reached, cx);
            return true;
        }
        // Upgrade, explicit `--data-dir`, and Settings recovery setup must never
        // overwrite an existing workspace; only a genuine first run may claim
        // the untouched starting workspace.
        let claim = self
            .onboarding_first_run
            .then(|| {
                self.layout.as_ref().and_then(|layout| {
                    super::workspace::claim_first(layout, &bind.item.display_name)
                })
            })
            .flatten();
        let (item, connection) = (bind.item.clone(), bind.connection.clone());
        match claim {
            Some((base, proposed)) => {
                self.propose_binding(base, proposed, item, connection, "", cx)
            }
            None => self.bind_workspace(item, connection, "", cx),
        }
        true
    }

    /// Show a profile flow's steps in the content area and follow its events.
    fn attach_profile_flow(
        &mut self,
        flow: Entity<super::profile_management::flow::Flow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&flow.read(cx).focus_handle(cx), cx);
        let events = cx.subscribe_in(&flow, window, |browser, flow, event, window, cx| {
            if !browser
                .profile_flow
                .as_ref()
                .is_some_and(|(active, _)| active == flow)
            {
                return;
            }
            use super::profile_management::flow::Event;
            match event {
                Event::Bind(selected) => {
                    let name = flow.read(cx).workspace.clone();
                    browser.bind_new_workspace(selected, &name, cx);
                }
                Event::Open(open) => {
                    let flow = flow.read(cx);
                    let (own, label) = (flow.own.clone(), flow.workspace.clone());
                    browser.open_from_setup(open.clone(), own, Some(label), window, cx);
                }
                Event::Skip => {
                    let empty = browser
                        .layout
                        .as_ref()
                        .is_some_and(|layout| layout.model().tab().is_none());
                    if empty && !flow.read(cx).existing {
                        let creation = browser.creation_target();
                        browser.create_from(
                            super::layout_edit::Create::Tab,
                            creation.as_ref(),
                            window,
                            cx,
                        );
                    }
                }
                // First run's alone.
                Event::Adopted(..) | Event::Gone(_) | Event::Terminal => {}
                Event::Close => {
                    browser.profile_flow = None;
                    // It also closes by itself, once its agent is up: a code
                    // being typed in the banner keeps the keys then.
                    if !browser.code_has_keys(window, cx)
                        && let Some(focus) = &browser.navigation
                    {
                        window.focus(focus, cx);
                    }
                }
            }
            cx.notify();
        });
        self.profile_flow = Some((flow, events));
        cx.notify();
    }
}

/// A line short enough for the status row: how many shells were left running,
/// and the command that lists each of their servers.
fn shells_left(shells: &[std::path::PathBuf]) -> Option<String> {
    let count = shells.len();
    let mut servers: Vec<_> = shells.iter().map(|socket| socket.display()).collect();
    servers.sort_by_key(ToString::to_string);
    servers.dedup_by_key(|server| server.to_string());
    let list = servers
        .iter()
        .map(|server| format!("tmux -S {server} ls"))
        .collect::<Vec<_>>()
        .join(" and ");
    match count {
        0 => None,
        1 => Some(format!("1 earlier shell keeps running: {list}.")),
        _ => Some(format!("{count} earlier shells keep running: {list}.")),
    }
}

/// Workspace `id` of `layout`, while its profile is still `previous`. One with
/// a profile takes `profile_id`, and its panes stay as they are; one without
/// is returned unchanged, to be bound.
fn rebind<'a>(
    layout: &'a mut Layout,
    id: &str,
    previous: Option<&str>,
    profile_id: &str,
) -> Option<&'a mut Workspace> {
    let space = layout
        .workspaces
        .iter_mut()
        .find(|space| space.id == id && space.profile_id.as_deref() == previous)?;
    if previous.is_some() {
        space.profile_id = Some(profile_id.to_owned());
    }
    Some(space)
}

/// Whether another default-library `Browser` window is already running onboarding.
fn has_other_default_onboarding(window: &Window, cx: &gpui::App) -> bool {
    let current = window.window_handle().window_id();
    cx.windows()
        .into_iter()
        .filter(|handle| handle.window_id() != current)
        .filter_map(|handle| handle.downcast::<Browser>())
        .any(|handle| {
            handle
                .read(cx)
                .is_ok_and(|browser| browser.directory.is_none() && browser.onboarding.is_some())
        })
}

/// If another default-library `Browser` window is already running onboarding,
/// activate it on the next tick and return `true` so a second concurrent flow
/// is never started.
fn focus_existing_default_onboarding(window: &Window, cx: &mut Context<Browser>) -> bool {
    let current = window.window_handle().window_id();
    let existing = cx
        .windows()
        .into_iter()
        .filter(|handle| handle.window_id() != current)
        .filter_map(|handle| handle.downcast::<Browser>())
        .find(|handle| {
            handle
                .read(cx)
                .is_ok_and(|browser| browser.directory.is_none() && browser.onboarding.is_some())
        });
    if let Some(handle) = existing {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roster::content::tests::provider_joined;

    #[test]
    fn transfers_and_new_windows_retain_exact_connection_ownership() {
        let (_first_dir, first) = provider_joined("a");
        let (_second_dir, second) = provider_joined("a");
        let mut layout = Layout::initial("/tmp".into());
        layout.add_workspace("Second".into());
        let mut registry = Registry::default();
        assert!(registry.can_transfer(&layout.workspaces[0], &layout.workspaces[1]));
        for space in &mut layout.workspaces {
            space.profile_id = Some("profile-a".into());
        }
        assert!(!registry.can_transfer(&layout.workspaces[0], &layout.workspaces[1]));
        assert!(registry.bind(&layout.workspaces[0], first.clone()));
        assert!(registry.bind(&layout.workspaces[1], first.clone()));
        assert!(registry.can_transfer(&layout.workspaces[0], &layout.workspaces[1]));
        let inherited = registry.inherit();
        assert!(
            matches!(inherited.route(&layout.workspaces[0]), Route::Bound(c) if c.connection_key() == first.connection_key())
        );
        assert!(registry.bind(&layout.workspaces[1], second));
        assert!(!registry.can_transfer(&layout.workspaces[0], &layout.workspaces[1]));
        registry.retry(&layout.workspaces[0]);
        assert!(matches!(
            registry.route(&layout.workspaces[0]),
            Route::Unavailable
        ));
        assert!(
            matches!(inherited.route(&layout.workspaces[0]), Route::Bound(c) if c.connection_key() == first.connection_key())
        );
    }

    #[test]
    fn a_restarted_instance_retires_only_workspaces_still_bound_to_it() {
        let (_a, old) = provider_joined("a");
        let (_b, new) = provider_joined("a");
        let mut layout = Layout::initial("/".into());
        layout.workspaces[0].profile_id = Some("profile-a".into());
        layout.add_workspace("Another".into());
        layout.workspaces[1].profile_id = Some("profile-a".into());
        let mut registry = Registry::default();
        for space in &layout.workspaces {
            assert!(registry.bind(space, old.clone()));
        }
        registry.expire_connection(&old.connection_key());
        assert!(
            layout
                .workspaces
                .iter()
                .all(|s| matches!(registry.route(s), Route::Unavailable))
        );
        assert!(registry.bind(&layout.workspaces[0], new.clone()));
        registry.expire_connection(&old.connection_key());
        assert!(
            matches!(registry.route(&layout.workspaces[0]),Route::Bound(c) if c.connection_key()==new.connection_key())
        );
    }

    #[test]
    fn saved_bindings_never_fall_back_and_reconciliation_invalidates_changed_owners() {
        let (_a_dir, a) = provider_joined("a");
        let (_b_dir, b) = provider_joined("b");
        let mut layout = Layout::initial("/tmp".into());
        let first = layout.selected.clone();
        layout.workspaces[0].profile_id = Some("profile-a".into());
        layout.add_workspace("Second".into());
        layout.workspaces[1].profile_id = Some("profile-b".into());
        let mut registry = Registry::default();
        assert!(registry.reconcile(&layout, None).is_empty());
        assert!(matches!(
            registry.route(&layout.workspaces[0]),
            Route::Unavailable
        ));
        assert!(!registry.bind(&layout.workspaces[0], b.clone()));
        assert!(registry.bind(&layout.workspaces[0], a.clone()));
        assert!(registry.bind(&layout.workspaces[1], b.clone()));
        let retained = match registry.route(&layout.workspaces[0]) {
            Route::Bound(c) => c.clone(),
            _ => panic!("bound"),
        };
        assert_eq!(retained.identity(), a.identity());
        registry.retry(&layout.workspaces[1]);
        assert!(matches!(
            registry.route(&layout.workspaces[1]),
            Route::Unavailable
        ));
        assert!(matches!(
            registry.route(&layout.workspaces[0]),
            Route::Bound(_)
        ));
        layout.workspaces[0].profile_id = Some("profile-b".into());
        assert!(matches!(
            registry.route(&layout.workspaces[0]),
            Route::Unavailable
        ));
        registry.reconcile(&layout, None);
        assert_eq!(retained.identity(), a.identity());
        assert!(registry.bind(&layout.workspaces[0], b));
        layout.workspaces.retain(|space| space.id != first);
        registry.reconcile(&layout, None);
        assert!(!registry.entries.contains_key(&first));
        layout.workspaces[0].profile_id = None;
        registry.reconcile(&layout, None);
        assert!(matches!(
            registry.route(&layout.workspaces[0]),
            Route::Standalone
        ));
        assert!(registry.entries.is_empty());
    }

    #[test]
    fn reconcile_caps_concurrency_shares_in_flight_profile_and_inherit_drops_failures() {
        let root = tempfile::tempdir().unwrap();
        let bin = crate::desktop::tests::write_test_script(
            root.path(),
            "provider",
            "#!/bin/sh\nexit 1\n",
        );
        let client = Client::new(bin, "/usr/bin:/bin".into()).unwrap();

        let mut layout = Layout::initial("/work".into());
        layout.workspaces[0].profile_id = Some("profile-a".into());
        layout.add_workspace("A-copy".into());
        layout.workspaces[1].profile_id = Some("profile-a".into());
        layout.add_workspace("B".into());
        layout.workspaces[2].profile_id = Some("profile-b".into());
        layout.add_workspace("C".into());
        layout.workspaces[3].profile_id = Some("profile-c".into());

        let mut registry = Registry::default();
        // Workspaces 0 and 1 share profile-a (1 attempt); concurrency cap is 2 so profile-c waits.
        let work = registry.reconcile(&layout, Some(&client));
        assert_eq!(work.len(), 2);
        assert_eq!(work[0].workspace, layout.workspaces[0].id);
        assert_eq!(work[1].workspace, layout.workspaces[2].id);

        // Failing profile-a propagates the failure to both waiting workspaces on profile-a.
        let mut iter = work.into_iter();
        let first = iter.next().unwrap().run();
        assert!(registry.accept(first));
        assert!(registry.failure(&layout.workspaces[0]).is_some());
        assert!(registry.failure(&layout.workspaces[1]).is_some());

        // Inheriting drops failed results so a new window retries them fresh, while keeping Ok bindings.
        let (_dir, conn_b) = provider_joined("b");
        assert!(registry.bind(&layout.workspaces[2], conn_b.clone()));
        let inherited = registry.inherit();
        assert!(inherited.failure(&layout.workspaces[0]).is_none());
        assert!(matches!(
            inherited.route(&layout.workspaces[2]),
            Route::Bound(c) if c.connection_key() == conn_b.connection_key()
        ));

        // rebind matches exact workspace id and previous profile_id; standalone stays None for adoption.
        let mut plain = Layout::initial("/work".into());
        let ws_id = plain.workspaces[0].id.clone();
        assert!(rebind(&mut plain, &ws_id, Some("profile-a"), "profile-b").is_none());
        assert!(
            rebind(&mut plain, &ws_id, None, "profile-b")
                .unwrap()
                .profile_id
                .is_none()
        );
        plain.workspaces[0].profile_id = Some("profile-a".into());
        assert_eq!(
            rebind(&mut plain, &ws_id, Some("profile-a"), "profile-b")
                .unwrap()
                .profile_id
                .as_deref(),
            Some("profile-b")
        );
    }

    /// One workspace says that the home moves while another on the same profile is
    /// looked up for the first time. That one fails as Core restarts, and takes the
    /// failure; the first must still be looked up again.
    #[test]
    fn a_moving_home_is_asked_for_again_after_another_workspace_fails() {
        let root = tempfile::tempdir().unwrap();
        let script = "#!/bin/sh\nexit 1\n";
        let bin = crate::desktop::tests::write_test_script(root.path(), "provider", script);
        let client = Client::new(bin, "/usr/bin:/bin".into()).unwrap();
        let mut layout = Layout::initial("/work".into());
        layout.workspaces[0].profile_id = Some("profile-a".into());
        layout.add_workspace("Moving".into());
        layout.workspaces[1].profile_id = Some("profile-a".into());
        let [opened, moving] = [0, 1].map(|at| layout.workspaces[at].id.clone());

        let mut registry = Registry::default();
        let work = registry.reconcile(&layout, Some(&client)).remove(0);
        assert_eq!(work.workspace, opened);
        let refused = Error::Profile(roster::Error::HomeMoving { retry_after: 10 });
        let entry = registry.entries.get_mut(&moving).unwrap();
        entry.settle(Err(refused), None, None, false, Instant::now());
        // Its time comes while the other is under way, which it waits for.
        registry.ask_again("profile-a");
        assert!(registry.reconcile(&layout, Some(&client)).is_empty());

        assert!(registry.accept(work.run()));
        assert!(
            registry
                .failure(&layout.workspaces[0])
                .is_some_and(restarting)
        );
        assert!(registry.entries[&moving].moving().is_some());
        assert_eq!(
            registry.ask_again_in(&opened),
            Some(("profile-a".into(), RESTARTING))
        );
    }

    /// After a move Core can list the profile as failed until its start has settled the
    /// move, and tries again itself, so the workspace waits, though not for ever: then
    /// Core's reason stands. One without Pro is locked, which is said at once.
    #[test]
    fn a_profile_that_failed_to_start_after_a_move_is_waited_for_and_a_locked_one_is_not() {
        let server = crate::desktop::tests::FakeCore::start("starting");
        let id = server.profile_id();
        let serving = serde_json::json!({
            "state": "serving",
            "protocol_version": 2,
            "core_version": roster::MINIMUM_CORE.to_string(),
            "profile_id": id,
            "display_name": "Work",
            "instance_id": "instance-starting",
            "machine": {"id": "machine-starting", "name": "laptop"},
            "home": true,
            "socket": server.socket_path(),
            "tmux_socket": server.connection().tmux_socket(),
            "credential_reference": {"type": "socket"},
        });
        let failed = serde_json::json!({
            "state": "failed", "profile_id": id, "display_name": "Work",
            "reason": "The database does not answer yet.",
        });
        let locked = serde_json::json!({
            "state": "inactive", "profile_id": id, "display_name": "Work",
            "code": "pro_required", "reason": "Needs Pro",
        });
        let root = tempfile::tempdir().unwrap();
        let shown = root.path().join("show.json");
        let script = format!("#!/bin/sh\n/bin/cat '{}'\n", shown.display());
        let bin = crate::desktop::tests::write_test_script(root.path(), "provider", &script);
        let client = Client::new(bin, "/usr/bin:/bin".into()).unwrap();
        let mut layout = Layout::initial("/work".into());
        layout.workspaces[0].profile_id = Some(id.into());
        let space = layout.workspaces[0].clone();
        for (listed, late, waits) in [
            (&failed, false, true),
            (&failed, true, false),
            (&locked, false, false),
        ] {
            let mut registry = Registry::default();
            let work = registry.reconcile(&layout, Some(&client)).remove(0);
            let moving = Error::Profile(roster::Error::HomeMoving { retry_after: 1 });
            let entry = registry.entries.get_mut(&space.id).unwrap();
            entry.result = Some(Err(moving));
            if late {
                entry.unanswered = Instant::now().checked_sub(RESTART);
            }
            std::fs::write(&shown, listed.to_string()).unwrap();
            assert!(registry.accept(work.run()));
            let asks = registry.ask_again_in(&space.id);
            assert_eq!(asks.is_some(), waits, "{listed}");
            if !waits {
                assert!(matches!(
                    registry.failure(&space),
                    Some(Error::Profile(roster::Error::NotReady))
                ));
                if late {
                    assert_eq!(registry.reason(&space), listed["reason"].as_str());
                }
                continue;
            }
            std::fs::write(&shown, serving.to_string()).unwrap();
            registry.ask_again(id);
            let work = registry.reconcile(&layout, Some(&client)).remove(0);
            assert!(registry.accept(work.run()));
            assert!(matches!(registry.route(&space), Route::Bound(_)));
        }
    }

    #[test]
    fn browser_profile_scoping_folders_retire_panes_and_first_open_gating() {
        let (_a_dir, conn_a) = provider_joined("a");
        let (_b_dir, conn_b) = provider_joined("b");
        let directory = tempfile::tempdir().unwrap();
        drop(agent_interface_store::Store::open_or_create(directory.path()).unwrap());
        let mut store =
            agent_interface_store::Store::open_existing_writable(directory.path()).unwrap();
        let mut base = store.load().unwrap();
        let mut model = base.model().clone();
        model.add_tab(None, "/".into(), true);
        model.add_tab(None, "/repo/one".into(), true);
        model.add_tab(None, "/repo/one".into(), true);
        model.add_workspace("Second".into());
        model.add_tab(None, "/repo/two".into(), true);
        let first_ws = model.workspaces[0].id.clone();
        model.choose_workspace(&first_ws);
        assert!(!store.save(&mut base, &model).unwrap().conflict);

        let mut browser = Browser {
            layout: Some(crate::library::WindowLayout::new(store.load().unwrap())),
            ..Default::default()
        };
        // workspace_folders excludes "/" and deduplicates repeated cwds in layout order.
        assert_eq!(
            browser.workspace_folders(),
            vec![
                std::path::PathBuf::from("/repo/one"),
                std::path::PathBuf::from("/repo/two"),
            ]
        );

        // Standalone workspace is available and owns its focused pane.
        let focused_pane = browser
            .layout
            .as_ref()
            .unwrap()
            .model()
            .pane()
            .unwrap()
            .id
            .clone();
        assert!(!browser.profile_content_unavailable());
        assert!(browser.keyboard_pane().is_some());
        assert!(matches!(
            browser.pane_owner(&focused_pane),
            Some(Owner::Standalone)
        ));
        browser
            .browser_panes
            .insert(focused_pane.clone(), "standalone-agent".into());
        browser.retire_profile_panes();
        assert_eq!(
            browser.browser_panes.get(&focused_pane).map(String::as_str),
            Some("standalone-agent")
        );

        // Switching the workspace to a profile without a connection makes it unavailable
        // and hides keyboard_pane; profile_failure reports missing Core client first.
        browser.layout.as_mut().unwrap().model_mut().workspaces[0].profile_id =
            Some("profile-a".into());
        assert!(browser.profile_content_unavailable());
        assert!(browser.keyboard_pane().is_none());
        browser.profile_client = Some(Err(()));
        assert!(
            browser
                .profile_failure()
                .unwrap()
                .contains("could not be found")
        );
        browser.profile_client = None;

        // Binding the workspace changes pane owners from Standalone -> Bound(A),
        // retiring tracked panes, resetting focus, and surfacing any binding report.
        let space = browser.layout.as_ref().unwrap().model().workspaces[0].clone();
        assert!(browser.workspace_profiles.bind(&space, conn_a.clone()));
        assert!(!browser.profile_content_unavailable());
        assert!(browser.keyboard_pane().is_some());
        browser.binding_report = Some((first_ws.clone(), "1 earlier shell keeps running.".into()));
        browser.reset_focus = false;
        browser.retire_profile_panes();
        assert!(browser.browser_panes.is_empty());
        assert!(browser.reset_focus);
        let notice = browser.save_notice.as_deref().unwrap();
        assert!(notice.contains("workspace binding changed"), "{notice}");
        assert!(
            notice.contains("1 earlier shell keeps running."),
            "{notice}"
        );
        assert!(browser.binding_report.is_none());

        // Rebinding to another profile changes Owner(A) -> Owner(B) and retires panes again.
        browser.save_notice = None;
        browser.reset_focus = false;
        browser
            .browser_panes
            .insert(focused_pane.clone(), "profile-a-agent".into());
        browser.layout.as_mut().unwrap().model_mut().workspaces[0].profile_id =
            Some("profile-b".into());
        let space_b = browser.layout.as_ref().unwrap().model().workspaces[0].clone();
        assert!(browser.workspace_profiles.bind(&space_b, conn_b));
        browser.retire_profile_panes();
        assert!(browser.browser_panes.is_empty());
        assert!(browser.reset_focus);
        assert!(browser.save_notice.is_some());

        // first_open_answer defers Ok while a save is running and suppresses further answers until saved.
        browser.saving = true;
        assert_eq!(browser.first_open_answer(Ok(())), None);
        assert!(browser.first_open_saving);
        assert_eq!(browser.first_open_answer(Err("late")), None);
        browser.first_open_saving = false;
        browser.saving = false;
        assert_eq!(browser.first_open_answer(Ok(())), Some(Ok(())));
        assert_eq!(
            browser.first_open_answer(Err("failed")),
            Some(Err("failed"))
        );
    }
}
