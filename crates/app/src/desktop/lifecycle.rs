//! Pane, tab, and workspace lifecycle mutations, saves, and library reader handling.

use std::{collections::HashMap, path::PathBuf};

use agent_interface_model::{Attachment, Layout, Leaf, NameEdit, RenameOutcome, View};
use agent_interface_store::Document;
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, Window, prelude::*};

use super::{
    Browser, Create, EditingName, LeafIndex, NameEvent, NameField, ReconcileCache, Selection,
    Target, agent_status, creation_origin, edit_key, follow_agent::new_input, layout_edit,
    leave_view_proposal, navigation_origin, open_browser_with_status, profile_shells,
    recent_agents, tab_name, watch_swarm, workspace, workspace_profiles,
};
use crate::library::{Library, Update, WindowLayout};

impl Browser {
    /// A quick view keeps the keys when its last field goes away. A field
    /// that still has focus handles its own edits.
    pub(super) fn reader_has_keys(&self, window: &Window, cx: &gpui::App) -> bool {
        if self.quick.keyed() {
            window.focused(cx).is_none_or(|focused| {
                self.quick.is_panel(&focused) || self.navigation.as_ref() == Some(&focused)
            })
        } else {
            self.navigation
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window))
        }
    }

    pub(super) fn reader_edit(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let handled = self.reader_has_keys(window, cx)
            && !self.profile_flow_here(cx)
            // A quick view open over the panes is what Copy reads; Notes,
            // no view's, leaves nothing under it to read.
            && match self.quick.open().filter(|_| self.quick.keyed()) {
                Some(_) => self.quick.shown(),
                None => self
                    .keyboard_pane()
                    .and_then(|pane| self.views.get(&pane.id))
                    .map(|(view, _)| view.clone()),
            }
                .is_some_and(|view| {
                    view.update(cx, |view, cx| {
                        view.key(&edit_key(key).keystroke, window, cx)
                    })
                });
        let handled = handled
            || (!self.quick.keyed()
                && self.reader_has_keys(window, cx)
                && self.copy_words(&edit_key(key).keystroke, cx));
        if !handled {
            cx.propagate();
        }
    }

    /// Copy what is selected of the chosen pane's own words, such as why its session
    /// is not shown, unless something stands over them.
    pub(super) fn copy_words(&self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let chooser = self.chooser.as_ref().map(|open| &open.destination.pane);
        !self.profile_flow_here(cx)
            && self
                .keyboard_pane()
                .filter(|pane| chooser != Some(&pane.id))
                .and_then(|pane| self.terminals.get(&pane.id))
                .is_some_and(|terminal| {
                    terminal.update(cx, |terminal, cx| terminal.copy_said(key, cx))
                })
    }

    pub(super) fn close_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Over the panes, Settings or a quick view with the keys is what
        // Close closes.
        if self.settings.is_some() {
            return self.dismiss_settings(cx);
        }
        if self.onboarding.is_some() {
            return;
        }
        if self.quick.keyed() {
            return self.close_quick(cx);
        }
        // New profile's screens hide the panes: none closes unseen.
        if self.profile_flow_here(cx) {
            return;
        }
        // A new tab or pane waiting for a choice goes before anything saved.
        if self.drop_draft(cx) {
            return;
        }
        if self.saving || self.save_failed || self.close_pending {
            return;
        }
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        let Some(model) = self.layout.as_ref().map(WindowLayout::model) else {
            return;
        };
        let Some((tab, pane)) = model.tab().zip(model.pane()) else {
            return;
        };
        // A pinned tab's last pane stays, as the tab does.
        if tab.pinned && tab.tree.leaf_count() == 1 {
            return;
        }
        let (tab, pane) = (tab.id.clone(), pane.clone());
        let shells = self.own_shells([&pane]);
        self.close_checked(shells, window, cx, move |browser, window, cx| {
            if browser.saving || browser.save_failed {
                return false;
            }
            if let Some(update) = browser.library.as_ref().and_then(Library::take_update) {
                browser.apply(update);
            }
            let Some(proposal) = browser.close_pane_for(&origin, &tab, &pane) else {
                cx.notify();
                return false;
            };
            super::drafts::flush_in_background(cx);
            browser.save_edit(proposal, window, cx);
            true
        });
    }

    /// The shells the selected workspace's profile may have opened for
    /// `leaves`, one named for each, with its connection; none in a workspace
    /// without a reachable profile.
    pub(super) fn own_shells<'a>(
        &self,
        leaves: impl IntoIterator<Item = &'a Leaf>,
    ) -> Option<(agent_interface_roster::profiles::Connection, Vec<String>)> {
        let space = self.layout.as_ref()?.model().workspace()?;
        let workspace_profiles::Route::Bound(connection) = self.workspace_profiles.route(space)
        else {
            return None;
        };
        let ids: Vec<String> = leaves.into_iter().map(|leaf| leaf.id.clone()).collect();
        (!ids.is_empty()).then(|| (connection.clone(), ids))
    }

    /// Close with `close` at once or, while a command runs in one of
    /// `shells`, once the person agrees to end it. `close` says whether it
    /// saved the close; the shells end after that save.
    pub(super) fn close_checked(
        &mut self,
        shells: Option<(agent_interface_roster::profiles::Connection, Vec<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
        close: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> bool + 'static,
    ) {
        let Some((connection, ids)) = shells else {
            close(self, window, cx);
            return;
        };
        self.close_pending = true;
        let (socket, checked) = (connection.tmux_socket().to_owned(), ids.clone());
        let running = cx
            .background_executor()
            .spawn(async move { profile_shells::running(&socket, &checked) });
        cx.spawn_in(window, async move |this, cx| {
            let agreed = if running.await {
                let Ok(answer) = this.update_in(cx, |_, window, cx| {
                    window.prompt(
                        gpui::PromptLevel::Warning,
                        "Close this terminal?",
                        Some("A command is still running in it. Closing ends it."),
                        &[
                            gpui::PromptButton::ok("Close"),
                            gpui::PromptButton::cancel("Cancel"),
                        ],
                        cx,
                    )
                }) else {
                    return;
                };
                answer.await == Ok(0)
            } else {
                true
            };
            let _ = this.update_in(cx, |browser, window, cx| {
                browser.close_pending = false;
                if agreed {
                    browser.shells_after_close = Some((connection, ids));
                    if !close(browser, window, cx) {
                        browser.shells_after_close = None;
                        // Changed while the person was asked: say why nothing closed.
                        if browser.save_notice.is_none() {
                            browser.save_notice =
                                Some("Nothing was closed. Choose Close again.".into());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn detach_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A draft is what is selected: it has no session to detach.
        if self.saving
            || self.save_failed
            || self.settings.is_some()
            || self.onboarding.is_some()
            || self.draft.is_some()
            || self.profile_flow_here(cx)
        {
            return;
        }
        self.quick_keys_for_command(window, cx);
        let Some(model) = self.layout.as_ref().map(WindowLayout::model) else {
            return;
        };
        let Some((space, leaf)) = model.workspace().zip(model.pane()) else {
            return;
        };
        let (workspace, profile_id, leaf) =
            (space.id.clone(), space.profile_id.clone(), leaf.clone());
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Some(layout) = &self.layout else { return };
        let (base, mut proposed) = layout.save_snapshot();
        // Detaching is a local layout edit, so an unavailable provider need not
        // be contacted. Recheck the exact displayed workspace and leaf instead.
        if !proposed
            .workspace()
            .is_some_and(|space| space.id == workspace && space.profile_id == profile_id)
            || proposed.pane() != Some(&leaf)
            || !proposed.detach_pane()
        {
            return;
        }
        self.save_edit((base, proposed), window, cx);
    }

    /// Return the view in `leaf` to the new-pane chooser, as Detach does for
    /// the focused pane. Only the pane as displayed leaves: a change to it,
    /// or to its workspace, saved meanwhile elsewhere refuses the edit.
    pub(super) fn leave_view(
        &mut self,
        leaf: &str,
        view: &View,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        let Some(model) = self.layout.as_ref().map(WindowLayout::model) else {
            return;
        };
        let Some(space) = model.workspace() else {
            return;
        };
        let Some(shown) = model
            .tab()
            .and_then(|tab| tab.tree.leaves().into_iter().find(|pane| pane.id == leaf))
            .cloned()
        else {
            return;
        };
        let (workspace, profile_id) = (space.id.clone(), space.profile_id.clone());
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Some(proposal) = self
            .layout
            .as_ref()
            .and_then(|layout| leave_view_proposal(layout, &workspace, &profile_id, &shown, view))
        else {
            return;
        };
        self.save_edit(proposal, window, cx);
    }

    pub(super) fn close_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() || self.onboarding.is_some() {
            return;
        }
        self.quick_keys_for_command(window, cx);
        if self.profile_flow_here(cx) {
            return;
        }
        if self.drop_draft(cx) {
            return;
        }
        self.close_tab_id(None, window, cx);
    }

    /// Close the current workspace's tab `id`, else its selected tab. A
    /// pinned tab is never closed.
    pub(super) fn close_tab_id(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed || self.close_pending {
            return;
        }
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        let Some(model) = self.layout.as_ref().map(WindowLayout::model) else {
            return;
        };
        let tab = match &id {
            Some(id) => model
                .workspace()
                .and_then(|space| space.tabs.iter().find(|tab| &tab.id == id)),
            None => model.tab(),
        };
        let Some(tab) = tab.filter(|tab| !tab.pinned) else {
            return;
        };
        let shells = self.own_shells(tab.tree.leaves());
        let checked = shells.as_ref().map(|(_, ids)| ids.clone());
        let tab = tab.id.clone();
        self.close_checked(shells, window, cx, move |browser, window, cx| {
            if browser.saving || browser.save_failed {
                return false;
            }
            if let Some(update) = browser.library.as_ref().and_then(Library::take_update) {
                browser.apply(update);
            }
            // A pane that arrived during the check was neither checked nor
            // would its shell end.
            let now = browser
                .layout
                .as_ref()
                .and_then(|layout| layout.model().workspace())
                .and_then(|space| space.tabs.iter().find(|shown| shown.id == tab))
                .and_then(|shown| browser.own_shells(shown.tree.leaves()))
                .map(|(_, ids)| ids);
            if now != checked {
                browser.save_notice = Some("The tab changed. Choose Close Tab again.".into());
                cx.notify();
                return false;
            }
            let Some(proposal) = browser.close_tab_for(&origin, &tab) else {
                cx.notify();
                return false;
            };
            super::drafts::flush_in_background(cx);
            browser.save_edit(proposal, window, cx);
            true
        });
    }

    pub(super) fn detach_pane(
        &mut self,
        target: &Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Some(layout) = &self.layout else {
            return;
        };
        let expected = target
            .connection
            .as_ref()
            .map(|c| workspace_profiles::Owner::Bound(c.connection_key()))
            .unwrap_or(workspace_profiles::Owner::Standalone);
        if self.pane_owner(&target.leaf.id).as_ref() != Some(&expected) {
            return;
        }
        let (base, mut proposed) = layout.save_snapshot();
        if !target.detach_from(&mut proposed) {
            return;
        }
        self.save_edit((base, proposed), window, cx);
    }

    /// A finished sign-in has nothing left to show, so its pane goes.
    pub(super) fn close_ended_pane(
        &mut self,
        target: &Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Some(layout) = &self.layout else {
            return;
        };
        let shown = layout
            .model()
            .pane()
            .is_some_and(|leaf| leaf.id == target.leaf.id);
        let (base, mut proposed) = layout.save_snapshot();
        if !target.close_from(&mut proposed) {
            return;
        }
        if shown {
            self.save_edit((base, proposed), window, cx);
        } else {
            // A pane out of view closes without disturbing what the person is doing.
            self.pending_save = Some((base, proposed));
            self.save(cx);
        }
    }

    /// Save a layout edit that removes panes, leaving nothing half-edited.
    /// The panel has the keys until the save lands, then the terminal left
    /// selected.
    pub(super) fn save_edit(
        &mut self,
        proposal: (Document, Layout),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_to_focus = proposal.1.pane().map(|leaf| leaf.id.clone());
        self.pending_save = Some(proposal);
        self.editing = None;
        self.chooser = None;
        self.close_menus();
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
    }

    pub(super) fn open_another(&mut self, cx: &mut Context<Self>) {
        let source = self
            .source
            .clone()
            .unwrap_or_else(|| Err("Source socket unavailable".into()));
        if let Err(error) = open_browser_with_status(
            self.directory.clone(),
            source,
            self.workspace_profiles.inherit(),
            self.profile_client.clone(),
            cx,
        ) {
            self.error = Some(format!("Cannot open window: {error}"));
            cx.notify();
        }
    }

    pub(super) fn stop_reader(&mut self, cx: &mut Context<Self>) {
        self.updates = None;
        if let Some(previous) = self.library.take() {
            cx.background_executor()
                .spawn(async move { drop(previous) })
                .detach();
        }
    }

    pub(super) fn open(&mut self, directory: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        self.jump = None;
        self.workspace_profiles = workspace_profiles::Registry::default();
        self.workspace_rosters.clear();
        self.pane_owners.clear();
        self.close_menus();
        self.binding_report = None;
        self.profile_flow = None;
        // First run belongs to the default library: another library ends it,
        // unfinished, so it returns at the next launch.
        self.onboarding = None;
        self.onboarding_first_run = false;
        self.deferred_upgrade_onboarding = None;
        self.first_open = false;
        self.first_open_saving = false;
        self.first_bind = None;
        self.removed_profile = None;
        self.unbound_workspace = None;
        self.library_generation += 1;
        self.pending_profile = None;
        self.bind_after_save = None;
        self.views.clear();
        self.new_panes.clear();
        // Their views go at the next draw, which frees their frames.
        self.browser_panes.clear();
        self.watched_browsers.clear();
        // Another library's panes may share these IDs.
        self.openings.clear();
        self.expected_agents.clear();
        self.unsaved_feeds.clear();
        self.section_saving = None;
        self.watched_swarms.clear();
        self.editing = None;
        self.chooser = None;
        self.shell_after_save = None;
        self.shell_to_open = None;
        self.shells_after_close = None;
        self.resize = None;
        self.pane_drag = None;
        self.pane_motion = None;
        self.name_click = None;
        self.presence_notice = None;
        self.folded_agents.clear();
        self.collapsed_swarms.clear();
        self.reconcile = ReconcileCache::default();
        self.agent_actions_in_flight.clear();
        self.under_way.clear();
        self.save_notice = None;
        self.stop_reader(cx);
        self.terminals.clear();
        self.window_choices.clear();
        self.reset_focus = true;
        self.directory = directory.clone();
        self.layout = None;
        self.error = None;
        self.loading = true;
        self.start_reader(cx);
    }

    /// Focus the agent's existing pane, else open it in a new tab named after it.
    pub(super) fn go_to_agent_target(
        &mut self,
        target: &navigation_origin::AgentTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = target.remote_profile.is_none() || self.agent_target_is_current(target);
        let found = current && self.select_agent_target(target);
        let went = found || (current && self.open_session_tab(target, &target.name, window, cx));
        self.save_notice = (!went).then(|| "The original agent destination is unavailable.".into());
        // A tab made for it is shown once it is saved.
        if found {
            self.reveal_selected_tab();
        }
        // An empty pane lists the quiet agents gone to last: only those
        // actually gone to.
        if went && let Some(profile) = target.origin.profile() {
            recent_agents::went_to(profile, &target.name);
        }
        self.close_menus();
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Select this run's existing pane or open a tab on its agent's profile.
    pub(super) fn open_run_view(
        &mut self,
        agent: &navigation_origin::AgentTarget,
        session: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.agent_target_is_current(agent) {
            return;
        }
        let target = navigation_origin::AgentTarget {
            name: session.to_owned(),
            // The view is the run's, whoever has the agent's name.
            registration: None,
            ..agent.clone()
        };
        if self.select_agent_target(&target) || self.open_session_tab(&target, name, window, cx) {
            self.save_notice = None;
        } else {
            self.save_notice = Some("The run's view is unavailable.".into());
        }
        self.close_menus();
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Keep the original profile and transport when opening a new tab.
    fn open_session_tab(
        &mut self,
        target: &navigation_origin::AgentTarget,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.saving || self.save_failed || !self.select_workspace_origin(&target.origin) {
            return false;
        }
        let Some(layout) = &self.layout else {
            return false;
        };
        let Some(space) = layout.model().workspace() else {
            return false;
        };
        let workspace_profiles::Route::Bound(connection) = self.workspace_profiles.route(space)
        else {
            return false;
        };
        let (base, mut proposed) = layout.save_snapshot();
        let opened = proposed.add_tab(Some(tab_name(name)), "/".into(), true)
            && proposed.attach(Some(super::pane_open::profile_attachment(
                connection,
                target.name.clone(),
                target.remote_profile.clone(),
            )));
        if opened {
            self.creation_from = Some(Selection::capture(layout.model()));
            self.expect_agents(&proposed, |_| target.registration.clone());
            self.save_edit((base, proposed), window, cx);
        }
        opened
    }

    pub(super) fn start_reader(&mut self, cx: &mut Context<Self>) {
        let directory = self.directory.clone();
        let (wake, mut woken) = mpsc::unbounded();
        match Library::start(directory, move || {
            let _ = wake.unbounded_send(());
        }) {
            Ok(library) => self.library = Some(library),
            Err(error) => {
                self.error = Some(error.to_string());
                self.loading = false;
            }
        }
        self.updates = Some(cx.spawn(async move |this, cx| {
            while woken.next().await.is_some() {
                if this
                    .update(cx, |browser, cx| {
                        if let Some(update) =
                            browser.library.as_ref().and_then(Library::take_update)
                        {
                            browser.apply(update);
                            // A hidden window draws it when it shows.
                            if !browser.window_hidden {
                                cx.notify();
                            }
                        }
                        // Also when another handler took the update before.
                        browser.end_closed_videos(cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        if !self.window_hidden {
            cx.notify();
        }
    }

    pub(super) fn apply(&mut self, update: Update) {
        self.loading = false;
        self.error = update.error.map(|error| error.to_string());
        if let Some(document) = update.document {
            if let Some(layout) = &mut self.layout {
                let before = layout.model().clone();
                match layout.refresh(document, "layouts.db".as_ref()) {
                    Ok(result) if result.conflict => {
                        self.reset_focus = true;
                        self.account_menu = None;
                        self.error =
                            Some("The library changed. Showing the latest saved layout.".into());
                    }
                    Ok(result) => {
                        self.reset_focus |= result.active_tree_changed
                            && new_input(&self.workspace_profiles, before, layout.model());
                        // Its pane may have moved from under it.
                        if result.active_tree_changed {
                            self.account_menu = None;
                        }
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            } else {
                self.layout = Some(WindowLayout::new(document));
                self.reconcile = ReconcileCache::default();
            }
        }
    }

    /// End the videos in panes the layout no longer has. A hidden window lets
    /// go of those only when it draws again, and until then a video would be
    /// heard with no controls anywhere.
    fn end_closed_videos(&self, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.as_ref().filter(|_| self.window_hidden) else {
            return;
        };
        let index = LeafIndex::from_layout(layout.model());
        for (id, (pane, _)) in &self.views {
            if !index.has_view(id, &pane.read(cx).view) {
                pane.update(cx, |pane, cx| pane.leave_videos(cx));
            }
        }
    }

    pub(super) fn begin_name(&mut self, tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.selected_navigation_origin();
        self.begin_name_from(tab, origin.as_ref(), window, cx);
    }

    pub(super) fn begin_name_from(
        &mut self,
        tab: bool,
        origin: Option<&navigation_origin::Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A new tab's draft, selected in place of the tab, has no name yet.
        let drafting = self
            .draft
            .as_ref()
            .is_some_and(|draft| draft.split.is_none());
        if self.saving || self.save_failed || self.editing.is_some() || tab && drafting {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.selected_origin_is_current(origin) {
            self.save_notice = Some("The workspace changed. Choose Rename again.".into());
            cx.notify();
            return;
        }
        let target = self.layout.as_ref().and_then(|layout| {
            if tab {
                layout.model().edit_tab_name()
            } else {
                layout.model().edit_workspace_name()
            }
        });
        let Some(target) = target else {
            return;
        };
        self.edit_name(Some(target), tab, window, cx);
    }

    pub(super) fn begin_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.save_failed || self.editing.is_some() || self.layout.is_none() {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        // Without Agent Interface Core the name is typed in place, as it always was.
        if matches!(self.profile_client, Some(Err(_))) {
            self.edit_name(None, false, window, cx);
        } else {
            self.request_profile_workspace(cx);
        }
    }

    pub(super) fn edit_name(
        &mut self,
        target: Option<NameEdit>,
        tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = target.as_ref().map_or("", NameEdit::name);
        let field = cx.new(|cx| NameField::new(name, window, cx));
        let events = cx.subscribe_in(&field, window, |browser, field, event, window, cx| {
            if !browser
                .editing
                .as_ref()
                .is_some_and(|edit| edit.field == *field)
            {
                return;
            }
            match event {
                NameEvent::Changed(_) => {}
                NameEvent::Save => browser.submit_name(window, cx),
                NameEvent::Cancel => {
                    if field.read(cx).focus.is_focused(window)
                        && let Some(focus) = &browser.navigation
                    {
                        window.focus(focus, cx);
                    }
                    browser.editing = None;
                    cx.notify();
                }
            }
        });
        self.workspace_menu = false;
        self.tab_menu = None;
        self.chooser = None;
        self.reset_focus = false;
        self.save_notice = None;
        self.editing = Some(EditingName {
            origin: self.selected_navigation_origin(),
            target,
            tab,
            field,
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn submit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self
            .selected_origin_is_current(self.editing.as_ref().and_then(|edit| edit.origin.as_ref()))
        {
            self.editing = None;
            self.save_notice = Some("The workspace changed. Edit its name again to retry.".into());
            if let Some(focus) = &self.navigation {
                window.focus(focus, cx);
            }
            cx.notify();
            return;
        }
        let (Some(edit), Some(layout)) = (&self.editing, &mut self.layout) else {
            return;
        };
        let outcome = if self.saving || self.save_failed {
            // The name waits, still being edited, until that save settles: a
            // rename made now would be replaced by what it lands, and a new
            // workspace's proposal must not replace the one in flight.
            RenameOutcome::Empty
        } else if let Some(target) = &edit.target {
            target.apply(layout.model_mut(), edit.field.read(cx).value())
        } else if let Some(proposal) = workspace::create(layout, edit.field.read(cx).value()) {
            self.creation_from = Some(Selection::capture(layout.model()));
            self.pending_save = Some(proposal);
            RenameOutcome::Applied
        } else {
            RenameOutcome::Empty
        };
        match outcome {
            RenameOutcome::Empty => return,
            RenameOutcome::Changed => {
                self.editing = None;
                self.save_notice =
                    Some("The name or selection changed. Rename it again to retry.".into());
            }
            RenameOutcome::Applied => {
                self.editing = None;
                self.save(cx);
            }
        }
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    pub(super) fn delete_workspace(
        &mut self,
        expected: &str,
        origin: Option<&navigation_origin::Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.selected_origin_is_current(origin) {
            self.save_notice = Some("The workspace changed. Open its options again.".into());
            cx.notify();
            return;
        }
        let Some(proposal) = self
            .layout
            .as_ref()
            .and_then(|layout| workspace::delete(layout, expected))
        else {
            self.save_notice = Some(
                "Only an empty workspace can be deleted, and one workspace must remain.".into(),
            );
            cx.notify();
            return;
        };
        self.pending_save = Some(proposal);
        self.workspace_menu = false;
        self.editing = None;
        self.tab_menu = None;
        self.chooser = None;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
    }

    #[cfg(test)]
    pub(super) fn create(&mut self, action: Create, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.creation_target();
        self.create_from(action, target.as_ref(), window, cx);
    }

    pub(super) fn create_from(
        &mut self,
        action: Create,
        target: Option<&creation_origin::Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create_with(action, target, None, window, cx);
    }

    /// [`Self::create_from`], the new pane taking the identity `pane` when given.
    pub(super) fn create_with(
        &mut self,
        action: Create,
        target: Option<&creation_origin::Target>,
        pane: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if !target.is_some_and(|target| self.creation_is_current(target)) {
            self.save_notice =
                Some("The destination changed. Choose New tab or Split again.".into());
            cx.notify();
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        // A pending peer write may replace the binding without changing selection.
        if !target.is_some_and(|target| self.creation_is_current(target)) {
            self.save_notice =
                Some("The destination changed. Choose New tab or Split again.".into());
            cx.notify();
            return;
        }
        let Some(cwd) = self.launch_directory() else {
            self.save_notice = Some("Cannot read the launch directory as text.".into());
            cx.notify();
            return;
        };
        let Some(layout) = &self.layout else {
            return;
        };
        self.creation_from = Some(Selection::capture(layout.model()));
        self.pending_creation = Some((action, cwd, pane));
        self.editing = None;
        self.chooser = None;
        self.tab_menu = None;
        self.workspace_menu = false;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
    }

    /// Where a new pane in the selected workspace starts, or none when the
    /// launch directory is not text.
    pub(super) fn launch_directory(&self) -> Option<String> {
        if self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .is_some_and(|space| space.profile_id.is_some())
        {
            return Some("/".into());
        }
        // An app opened from the Dock or Finder runs in "/". New terminals
        // start in the home folder instead, as other terminal apps do.
        std::env::current_dir()
            .ok()
            .map(|path| {
                if path.as_os_str() == "/" {
                    crate::library::location::user_home(None).unwrap_or(path)
                } else {
                    path
                }
            })
            .and_then(|path| path.to_str().map(str::to_owned))
    }

    /// Show a swarm in a tab of its own, named after it: the initiator in the
    /// left half and the members tiled in the right half, each opened through
    /// its own machine. A tab already carrying the swarm's name is shown
    /// instead. Nothing is started.
    pub(super) fn open_swarm_tab(
        &mut self,
        (initiator, name, members): (&str, &str, &[String]),
        target: Option<&creation_origin::Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !target.is_some_and(|target| self.creation_is_current(target)) {
            self.save_notice = Some("The destination changed. Open the swarm again.".into());
            cx.notify();
            return;
        }
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return;
        };
        let source = self.swarm_source(space);
        let mut registrations = HashMap::new();
        let wanted: Vec<Attachment> = match self.workspace_profiles.route(space) {
            workspace_profiles::Route::Bound(connection) => std::iter::once(initiator)
                .chain(members.iter().map(String::as_str))
                .map(|session| {
                    let target = self.agent_target(session);
                    let (remote, registration) = target.map_or((None, None), |target| {
                        (target.remote_profile, target.registration)
                    });
                    registrations.insert(session.to_owned(), registration);
                    super::pane_open::profile_attachment(connection, session.to_owned(), remote)
                })
                .collect(),
            _ => Vec::new(),
        };
        let registered = |session: &str| registrations.get(session).cloned().flatten();
        // A tab kept from an earlier swarm of the same name, pinned for
        // example, is not this swarm's unless it shows its members.
        let existing = space
            .tabs
            .iter()
            .find(|tab| {
                tab.name == name
                    && members.iter().all(|member| {
                        tab.tree.any_leaf(&mut |leaf| {
                            leaf.attachment
                                .as_ref()
                                .is_some_and(|attachment| attachment.session == *member)
                        })
                    })
            })
            .map(|tab| tab.id.clone());
        let key = (space.id.clone(), name.to_owned());
        let cwd = self.launch_directory();
        self.close_menus();
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        if let Some(tab) = existing {
            // Even the tab it was begun from: going there leaves the draft.
            self.draft = None;
            self.reset_focus |= layout.model_mut().choose_tab(&tab);
            let shown = layout.model().clone();
            self.expect_agents(&shown, registered);
            cx.notify();
            return;
        }
        let (Some(source), Some(cwd)) = (source, cwd) else {
            self.save_notice = Some("The workspace session source is unavailable.".into());
            cx.notify();
            return;
        };
        let mut wanted = wanted.into_iter();
        let Some(lead) = wanted.next() else {
            return;
        };
        // The tab shows these sessions whether or not a later read lists them.
        watch_swarm(&mut self.watched_swarms, key, &source, initiator, members);
        let (base, mut proposed) = layout.save_snapshot();
        if !proposed.add_group_tab(name.into(), lead, wanted.collect(), cwd) {
            return;
        }
        // The new tab is not in the displayed model yet; select it once saved.
        self.creation_from = Some(Selection::capture(layout.model()));
        self.expect_agents(&proposed, registered);
        self.pending_save = Some((base, proposed));
        self.save(cx);
    }

    /// The tmux server holding the sessions of a workspace's swarms.
    pub(super) fn swarm_source(&self, space: &agent_interface_model::Workspace) -> Option<String> {
        match self.workspace_profiles.route(space) {
            workspace_profiles::Route::Bound(connection) => {
                connection.tmux_socket().to_str().map(str::to_owned)
            }
            workspace_profiles::Route::Standalone | workspace_profiles::Route::Unavailable => None,
        }
    }

    /// Close the tabs of swarms that finished: once a list read in full no
    /// longer names a swarm seen running, a tab still showing only that swarm
    /// goes. What is running is noted on every update; closing waits until
    /// nothing else is being saved or edited. Whether it changed what the
    /// window shows: a library update taken, or a close saved.
    pub(super) fn close_finished_swarm_tabs(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(layout) = &self.layout else {
            return false;
        };
        let mut read: HashMap<&str, (String, Vec<agent_interface_roster::Swarm>)> = HashMap::new();
        for space in &layout.model().workspaces {
            if let Some(swarms) = self
                .workspace_agents(space)
                .and_then(agent_status::LiveAgents::read_swarms)
                && let Some(source) = self.swarm_source(space)
            {
                read.insert(&space.id, (source, swarms));
            }
        }
        let mut watched = std::mem::take(&mut self.watched_swarms);
        let spaces = &layout.model().workspaces;
        // A list from another server says nothing about a swarm seen on this
        // one, so a workspace that changed server forgets what it watched.
        watched.retain(|(space, _), (seen, _)| {
            spaces.iter().any(|other| other.id == *space)
                && read
                    .get(space.as_str())
                    .is_none_or(|(source, _)| source == seen)
        });
        // A workspace without a readable list keeps what it watched.
        let mut finished: Vec<(String, String)> = watched
            .keys()
            .filter(|(space, _)| read.contains_key(space.as_str()))
            .cloned()
            .collect();
        for (space, (source, swarms)) in &read {
            for swarm in swarms {
                let key = ((*space).to_owned(), swarm.name.clone());
                finished.retain(|other| *other != key);
                watch_swarm(&mut watched, key, source, &swarm.initiator, &swarm.members);
            }
        }
        self.watched_swarms = watched;
        // A save started here must not overlap one the person is about to
        // make; the swarm stays watched and the next update tries again.
        if finished.is_empty()
            || self.saving
            || self.save_failed
            || self.pending_save.is_some()
            || self.editing.is_some()
            || self.resize.is_some()
            || self.pane_drag.is_some()
        {
            return false;
        }
        let applied = match self.library.as_ref().and_then(Library::take_update) {
            Some(update) => {
                self.apply(update);
                self.end_closed_videos(cx);
                true
            }
            None => false,
        };
        let Some(layout) = &self.layout else {
            return applied;
        };
        let (base, mut proposed) = layout.save_snapshot();
        let mut closed = false;
        for key in finished {
            let (source, sessions) = &self.watched_swarms[&key];
            let sessions: Vec<&str> = sessions.iter().map(String::as_str).collect();
            if proposed.close_group_tabs(&key.0, &key.1, source, &sessions) {
                // Kept until a later read finds the tab gone, so a save the
                // library refused is tried again.
                closed = true;
            } else {
                self.watched_swarms.remove(&key);
            }
        }
        if closed {
            self.pending_save = Some((base, proposed));
            self.save(cx);
        }
        applied || closed
    }

    /// Pause the pane sources while the window is not visible; nothing is
    /// drawn then, so they are told directly. Shown again, the next frame
    /// sets them as the layout shows them, and each reads at once. The
    /// roster reads slowly only while no navigation window is visible.
    pub(super) fn window_shown(
        &mut self,
        visibility: gpui::WindowVisibility,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.window_hidden = !visibility.is_visible();
        let id = window.window_handle().window_id();
        #[cfg(target_os = "linux")]
        super::views::artifact_web::window_shown(id, visibility.is_visible());
        agent_status::window_shown(id, Some(visibility.is_visible()), cx);
        if let Some(attaching) = &self.chooser {
            attaching.view.read(cx).set_active(!self.window_hidden);
        }
        if self.window_hidden {
            self.service_watch = None;
            for terminal in self.terminals.values() {
                terminal.update(cx, |terminal, cx| terminal.set_window_hidden(true, cx));
            }
            for (view, _) in self.views.values() {
                // Paused, keeping its native page for when it shows again.
                view.read(cx).set_visible(false, false, cx);
            }
            for (chooser, _) in self.new_panes.values() {
                chooser.update(cx, |chooser, cx| chooser.set_visible(false, cx));
            }
            self.pause_quick(cx);
        } else {
            for terminal in self.terminals.values() {
                terminal.update(cx, |terminal, cx| terminal.set_window_hidden(false, cx));
            }
            if self.least_size_waits {
                self.remember_window(window, cx);
            }
            cx.notify();
        }
    }

    /// Save the feed of each Workspace pane switched in this window, so it
    /// reopens there; a pane switched only in another window keeps its saved
    /// feed. A switch stays unsaved until a save holding it lands, so one made
    /// while another save ran, or whose save met another window's edit, is
    /// saved after the next save lands.
    pub(super) fn save_feeds(&mut self, cx: &mut Context<Self>) {
        if self.unsaved_feeds.is_empty()
            || self.saving
            || self.save_failed
            || self.pending_save.is_some()
        {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
            self.end_closed_videos(cx);
            // The reader's wake finds nothing left to draw.
            if !self.window_hidden {
                cx.notify();
            }
        }
        let Some(layout) = &self.layout else {
            return;
        };
        let mut saved = HashMap::new();
        for tab in layout
            .model()
            .workspaces
            .iter()
            .flat_map(|space| &space.tabs)
        {
            tab.tree.for_each_leaf(&mut |leaf| {
                if let Some(view) = leaf
                    .view
                    .as_ref()
                    .filter(|view| view.kind == agent_interface_model::ViewKind::Reports)
                {
                    saved.insert(leaf.id.clone(), view.feed);
                }
            });
        }
        let views = &self.views;
        let feeds: HashMap<String, Option<agent_interface_model::Feed>> = self
            .unsaved_feeds
            .iter()
            .filter_map(|id| {
                let shown = views.get(id)?.0.read(cx).view.feed;
                (saved.get(id)? != &shown).then(|| (id.clone(), shown))
            })
            .collect();
        // What is saved already, or no longer a Workspace pane here, is done.
        self.unsaved_feeds.retain(|id| feeds.contains_key(id));
        let (base, mut proposed) = layout.save_snapshot();
        if proposed.set_feeds(|pane| feeds.get(pane).copied()) {
            self.save_in_background(base, proposed, cx);
        }
    }

    /// Save an edit the person did not ask for, such as a feed switched to or
    /// an agent's new machine: the notice of their own edit stays, and one that
    /// meets another window's edit says nothing, as it is tried again.
    pub(super) fn save_in_background(
        &mut self,
        base: Document,
        proposed: Layout,
        cx: &mut Context<Self>,
    ) {
        self.pending_save = Some((base, proposed));
        self.background_saving = true;
        let notice = self.save_notice.take();
        self.save(cx);
        self.save_notice = notice;
    }

    /// The tmux server of the shown workspace's own shells when it is a
    /// profile's: its profile's server.
    pub(super) fn profile_shells(&self) -> Option<std::path::PathBuf> {
        let space = self.layout.as_ref()?.model().workspace()?;
        match self.workspace_profiles.route(space) {
            workspace_profiles::Route::Bound(connection) => {
                Some(connection.tmux_socket().to_owned())
            }
            _ => None,
        }
    }

    pub(super) fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let profile_shells = self.profile_shells();
        let Some(layout) = &self.layout else {
            return;
        };
        let previous = layout
            .model()
            .workspace()
            .filter(|space| space.profile_id.is_none() || profile_shells.is_some())
            .and_then(|_| layout.model().tab())
            .cloned();
        let creation = self.pending_creation.take();
        let (mut base, mut local) = self
            .pending_save
            .take()
            .unwrap_or_else(|| layout.save_snapshot());
        let directory = self.directory.clone();
        // Discard all pending reads before saving. A fresh reader starts only
        // after applying the result, so no older snapshot can undo the commit.
        self.stop_reader(cx);
        self.saving = true;
        self.save_failed = false;
        self.save_notice = None;
        self.error = None;
        // Closing this window does not cancel a save while the app is running.
        // SQLite and its busy timeout never run on the UI thread.
        let pending = layout_edit::PendingSave::start();
        let work = cx.background_executor().spawn(async move {
            let _pending = pending;
            let result = layout_edit::save(
                directory.as_deref(),
                &mut base,
                &mut local,
                previous.as_ref(),
                profile_shells.as_deref(),
                creation,
            );
            (base, local, result)
        });
        cx.spawn(async move |this, cx| {
            let (base, local, result) = work.await;
            let _ = this.update(cx, |browser, cx| {
                browser.saving = false;
                let background = std::mem::take(&mut browser.background_saving);
                match result {
                    Ok(result) => {
                        let drag = browser.pane_drag.take();
                        let mut created = false;
                        if let Some(layout) = &mut browser.layout {
                            let follow = browser.creation_from.as_ref()
                                .is_some_and(|original| original.unchanged(layout.model()));
                            let before = layout.model().clone();
                            browser.reset_focus |= layout.saved(base, &result)
                                && new_input(&browser.workspace_profiles, before, layout.model());
                            if let Some(drag) = &drag {
                                if !result.conflict {
                                    // A pane dropped into another tab keeps the focus it was given there.
                                    if let Some(pane) = drag.landed(layout.model()) {
                                        browser.reset_focus |= layout.model_mut().choose_pane(pane);
                                    }
                                } else {
                                    browser.reset_focus |= return_unplaced_drag(layout, drag);
                                }
                            }
                            if follow && !result.conflict {
                                layout_edit::select_created(layout.model_mut(), &local);
                                browser.reset_focus = true;
                                created = true;
                            }
                        }
                        if created {
                            browser.reveal_selected_tab();
                        }
                        browser.creation_from = None;
                        if let Some((connection, ids)) = browser.shells_after_close.take()
                            && !result.conflict
                            && let Some(layout) = &browser.layout
                        {
                            browser.end_shells(connection, profile_shells::released(layout.model(), ids), cx);
                        }
                        browser.shell_to_open = if result.conflict { browser.shell_after_save = None; None } else { browser.shell_after_save.take() };
                        browser.start_reader(cx);
                        // Feeds that met another window's edit are saved
                        // again on the latest layout below, a moved agent's
                        // panes after the next roster read.
                        if result.conflict && !background {
                            // A profile's binding that did not land left no shells.
                            browser.binding_report = None;
                            if let Some(pane) = browser.section_saving.take() {
                                browser.openings.remove(&pane);
                            }
                            browser.save_notice = Some("The library changed. Your edit was not saved; repeat it on the latest layout to retry.".into());
                            // Any of these repeats the binding by itself.
                            if browser.first_bind.is_none()
                                && browser.pending_profile.is_none()
                                && browser.bind_after_save.is_none()
                            {
                                browser.first_bind_dropped("Its workspace changed meanwhile.", cx);
                            }
                        }
                        browser.section_saving = None;
                        if let Some((item, connection, name)) = browser.bind_after_save.take() {
                            browser.bind_workspace(item, connection, &name, cx);
                        }
                        browser.first_open_saved(!result.conflict, cx);
                        // A background save that met another window's edit
                        // left no notice, so a drop made during it still lands.
                        let reorder = if background && result.conflict {
                            browser.queued_reorder.take()
                        } else {
                            browser.finish_queued_reorder(Some(&result))
                        };
                        if let Some(reorder) = reorder {
                            browser.drop_reorder(reorder, cx);
                        }
                        browser.save_feeds(cx);
                    }
                    Err(error) => {
                        // Retain a drop made during the failed save until
                        // Retry succeeds or Discard drops it; a drag under way
                        // can no longer land.
                        browser.finish_queued_reorder(None);
                        // Retry saving sends the same background save.
                        browser.background_saving = background;
                        browser.reorder_target = None;
                        browser.save_failed = true;
                        browser.pending_save = Some((base, local));
                        // The status bar leads with "Changes not saved".
                        browser.error = Some(format!("{error}. Retry saving."));
                        if browser.first_open_saving {
                            // First run covers the window, so its own Try again
                            // repeats the edit; the failed one is dropped.
                            tracing::warn!(event = "first_run_pane_save_failed", %error, "First run's pane was not saved");
                            browser.discard_save(cx);
                            browser.first_open_saved(false, cx);
                        }
                        browser.first_bind_unsaved(cx);
                    }
                }
                browser.end_closed_videos(cx);
                // A hidden window draws the save when it shows.
                if !browser.window_hidden {
                    cx.notify();
                }
            });
        }).detach();
        if !self.window_hidden {
            cx.notify();
        }
    }

    /// Ask the profile to end the shells `ids`, whose panes are closed, and
    /// say so when one did not end.
    pub(super) fn end_shells(
        &self,
        connection: agent_interface_roster::profiles::Connection,
        ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() {
            return;
        }
        let ended = cx.background_executor().spawn(async move {
            let mut all = true;
            for id in ids {
                if let Err(error) = connection.end_shell(&id) {
                    tracing::warn!(event = "profile_shell_not_ended", pane_id = %id, ?error, "A closed pane's shell was not ended");
                    all = false;
                }
            }
            all
        });
        cx.spawn(async move |this, cx| {
            if !ended.await {
                let _ = this.update(cx, |browser, cx| {
                    browser.save_notice =
                        Some("The profile did not end a closed terminal's shell.".into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn discard_save(&mut self, cx: &mut Context<Self>) {
        if !self.save_failed || self.saving {
            return;
        }
        // Discarding the binding's own save drops it; saving it again could
        // fail the same way and leave nothing else to do.
        let proposed = self.pending_profile.take();
        self.binding_report = None;
        self.discard_removed_profile();
        let bind = self.bind_after_save.take();
        self.pending_save = None;
        self.queued_reorder = None;
        if let Some(pane) = self.section_saving.take() {
            self.openings.remove(&pane);
        }
        self.pending_creation = None;
        self.draft_choice = None;
        self.unsaved_feeds.clear();
        self.background_saving = false;
        self.creation_from = None;
        self.shell_after_save = None;
        self.shell_to_open = None;
        self.shells_after_close = None;
        self.resize = None;
        let drag = self.pane_drag.take();
        // A carried pane has no drag left to let it go.
        if let Some(motion) = &mut self.pane_motion {
            motion.release();
        }
        self.save_failed = false;
        self.save_notice = None;
        self.error = None;
        if let Some(layout) = &mut self.layout {
            self.reset_focus |= layout.discard_edits();
            if let Some(drag) = &drag {
                self.reset_focus |= return_unplaced_drag(layout, drag);
            }
            if let (Some((id, ..)), Some((flow, _))) = (proposed, &self.profile_flow) {
                let model = layout.model();
                flow.update(cx, |flow, _| flow.workspace_discarded(&id, model));
            }
        }
        self.start_reader(cx);
        if let Some((item, connection, name)) = bind {
            self.bind_workspace(item, connection, &name, cx);
        }
        cx.notify();
    }
}

/// When an unplaced cross-tab drag left the window viewing only its destination
/// tab and the dragged pane still lives in its origin tab, return to that tab.
fn return_unplaced_drag(layout: &mut WindowLayout, drag: &super::pane_drag::Drag) -> bool {
    let Some(home) = drag.returns_to(layout.model()) else {
        return false;
    };
    let still_home = layout
        .model()
        .workspace()
        .and_then(|space| space.tabs.iter().find(|tab| tab.id == home))
        .is_some_and(|tab| {
            tab.tree
                .leaves()
                .iter()
                .any(|leaf| leaf.id == drag.source())
        });
    if !still_home {
        return false;
    }
    let home = home.to_owned();
    layout.navigate_mut(|model| model.choose_tab(&home));
    true
}

#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests {
    use super::*;
    use agent_interface_store::Store;

    fn saved_browser(profile_id: Option<&str>) -> (tempfile::TempDir, Browser) {
        let directory = tempfile::tempdir().unwrap();
        drop(Store::open_or_create(directory.path()).unwrap());
        let mut store = Store::open_existing_writable(directory.path()).unwrap();
        let mut base = store.load().unwrap();
        let mut model = base.model().clone();
        model.add_tab(Some("First".into()), "/work".into(), true);
        model.workspaces[0].profile_id = profile_id.map(str::to_owned);
        assert!(!store.save(&mut base, &model).unwrap().conflict);
        let browser = Browser {
            layout: Some(WindowLayout::new(store.load().unwrap())),
            directory: Some(directory.path().to_owned()),
            ..Default::default()
        };
        (directory, browser)
    }

    #[test]
    fn own_shells_launch_directory_swarm_source_and_apply_follow_profile_and_conflict_rules() {
        let (_dir, conn) = crate::roster::content::tests::provider_joined("a");

        // Standalone workspace: no own_shells, no swarm_source.
        let (standalone_dir, mut standalone) = saved_browser(None);
        let leaf = standalone
            .layout
            .as_ref()
            .unwrap()
            .model()
            .pane()
            .unwrap()
            .clone();
        assert!(standalone.own_shells([&leaf]).is_none());
        assert!(
            standalone
                .swarm_source(&standalone.layout.as_ref().unwrap().model().workspaces[0])
                .is_none()
        );

        // Bound workspace: profile launch_directory is "/", swarm_source and own_shells require binding.
        let (_bound_dir, mut bound) = saved_browser(Some("profile-a"));
        let leaf_b = bound
            .layout
            .as_ref()
            .unwrap()
            .model()
            .pane()
            .unwrap()
            .clone();
        assert_eq!(bound.launch_directory().as_deref(), Some("/"));
        assert!(bound.own_shells([&leaf_b]).is_none());
        assert!(
            bound
                .swarm_source(&bound.layout.as_ref().unwrap().model().workspaces[0])
                .is_none()
        );

        let space = bound.layout.as_ref().unwrap().model().workspaces[0].clone();
        assert!(bound.workspace_profiles.bind(&space, conn.clone()));
        let (shell_conn, ids) = bound.own_shells([&leaf_b]).unwrap();
        assert!(shell_conn.connection_key() == conn.connection_key());
        assert_eq!(ids, vec![leaf_b.id.clone()]);
        assert_eq!(
            bound.swarm_source(&space).as_deref(),
            conn.tmux_socket().to_str()
        );

        // apply sets reset_focus when an external refresh changes the active tree or conflicts.
        let mut store = Store::open_existing_writable(standalone_dir.path()).unwrap();
        let mut peer_base = store.load().unwrap();
        let mut peer_model = peer_base.model().clone();
        peer_model.split(
            agent_interface_model::Direction::Right,
            "/work".into(),
            true,
        );
        assert!(!store.save(&mut peer_base, &peer_model).unwrap().conflict);
        standalone.reset_focus = false;
        standalone.apply(Update {
            document: Some(store.load().unwrap()),
            error: None,
        });
        assert!(standalone.reset_focus);
        assert!(standalone.error.is_none());
        assert_eq!(
            standalone
                .layout
                .as_ref()
                .unwrap()
                .model()
                .tab()
                .unwrap()
                .tree
                .leaf_count(),
            2
        );

        // Unsaved local edit colliding with a peer update reports conflict and sets reset_focus.
        let local_model = standalone.layout.as_mut().unwrap().model_mut();
        let local_edit = local_model.edit_workspace_name().unwrap();
        assert_eq!(
            local_edit.apply(local_model, "Local"),
            agent_interface_model::RenameOutcome::Applied
        );
        let mut peer_base = store.load().unwrap();
        let mut peer_model = peer_base.model().clone();
        let peer_edit = peer_model.edit_workspace_name().unwrap();
        assert_eq!(
            peer_edit.apply(&mut peer_model, "Peer"),
            agent_interface_model::RenameOutcome::Applied
        );
        assert!(!store.save(&mut peer_base, &peer_model).unwrap().conflict);
        standalone.reset_focus = false;
        standalone.apply(Update {
            document: Some(store.load().unwrap()),
            error: None,
        });
        assert!(standalone.reset_focus);
        assert!(
            standalone
                .error
                .as_deref()
                .is_some_and(|e| e.contains("The library changed"))
        );
    }

    #[gpui::test]
    fn close_checked_and_open_swarm_tab_enforce_target_reuse_and_cleanup(
        cx: &mut gpui::TestAppContext,
    ) {
        // Binding starts a real roster polling thread, whose wakes cross threads.
        crate::desktop::tests::allow_external_wakes(cx);
        let (_conn_dir, conn) = crate::roster::content::tests::provider_joined("a");
        let (dir, initial) = saved_browser(Some("profile-a"));
        let window = cx.add_window(|_, _| initial);

        // close_checked with None shells executes the close callback immediately without pending state.
        let ran = std::rc::Rc::new(std::cell::Cell::new(false));
        let ran_flag = ran.clone();
        window
            .update(cx, |browser, window, cx| {
                browser.close_checked(None, window, cx, move |_, _, _| {
                    ran_flag.set(true);
                    true
                });
                assert!(!browser.close_pending);
            })
            .unwrap();
        assert!(ran.get());

        // open_swarm_tab rejects a stale/missing target and rejects an unbound workspace.
        window
            .update(cx, |browser, window, cx| {
                browser.open_swarm_tab(("lead", "swarm-1", &["coder".into()]), None, window, cx);
                assert!(
                    browser
                        .save_notice
                        .as_deref()
                        .is_some_and(|m| m.contains("destination changed"))
                );
                browser.save_notice = None;
                let target = browser.creation_target();
                browser.open_swarm_tab(
                    ("lead", "swarm-1", &["coder".into()]),
                    target.as_ref(),
                    window,
                    cx,
                );
                assert!(
                    browser
                        .save_notice
                        .as_deref()
                        .is_some_and(|m| m.contains("session source is unavailable"))
                );

                // Bind the workspace and add a tab already showing the swarm's members:
                // open_swarm_tab selects that existing tab instead of saving a duplicate.
                let space = browser.layout.as_ref().unwrap().model().workspaces[0].clone();
                assert!(browser.workspace_profiles.bind(&space, conn.clone()));
                let first_tab = space.tabs[0].id.clone();
                let model = browser.layout.as_mut().unwrap().model_mut();
                assert!(model.add_tab(Some("swarm-1".into()), "/".into(), true));
                assert!(model.attach(Some(Attachment {
                    remote_profile: None,
                    session: "coder".into(),
                    source_socket: conn.tmux_socket().to_str().map(str::to_owned),
                })));
                let existing_swarm_tab = model.tab().unwrap().id.clone();
                assert!(model.choose_tab(&first_tab));
                browser.save_notice = None;
                let target = browser.creation_target();
                browser.open_swarm_tab(
                    ("lead", "swarm-1", &["coder".into()]),
                    target.as_ref(),
                    window,
                    cx,
                );
                assert_eq!(
                    browser.layout.as_ref().unwrap().model().tab().unwrap().id,
                    existing_swarm_tab
                );
                assert!(!browser.saving);
            })
            .unwrap();
        let _ = dir;
    }

    mod gpui_tests {
        use agent_interface_model::{Direction, View, ViewKind};
        use agent_interface_roster::{AgentDetails, Snapshot, Swarm};
        use gpui::{TestAppContext, VisualTestContext, point, px};

        use super::*;
        use crate::desktop::{
            AgentAction, TabAction,
            tests::{BrowserHarness, FakeCore, FakeReply},
        };

        fn select_all_chord() -> &'static str {
            if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            }
        }

        fn coder_snapshot(state: &str, registration_id: Option<&str>) -> Snapshot {
            let mut snapshot = Snapshot::default();
            snapshot.states.insert("coder".into(), state.into());
            snapshot.details.insert(
                "coder".into(),
                AgentDetails {
                    registration_id: registration_id.map(str::to_owned),
                    ..AgentDetails::default()
                },
            );
            snapshot
        }

        #[gpui::test]
        fn a_start_from_the_menu_says_so_until_the_agent_is_up(cx: &mut TestAppContext) {
            let (harness, mut vcx) =
                BrowserHarness::start(Some("lc-start"), true, coder_snapshot("offline", None), cx);
            let server = harness.server.as_ref().unwrap();
            let held = server.enqueue_held(
                "POST",
                "/api/agents/coder/start",
                FakeReply::ok(serde_json::json!({
                    "ok": true,
                    "session": "coder",
                    "already_existed": false,
                    "ready": "ready",
                    "reason": null,
                })),
            );
            let cursor = server.request_cursor();

            let ticket = harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.open_agent_menu("coder", None, point(px(80.0), px(120.0)), window, cx);
                    browser.agent_menu.as_ref().unwrap().ticket.clone()
                })
                .unwrap();
            vcx.refresh().unwrap();

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.agent_action(&ticket, AgentAction::Start { resume: true }, window, cx);
                })
                .unwrap();
            vcx.run_until_parked();

            let req = server.wait_for_request(cursor, "POST", "/api/agents/coder/start");
            assert_eq!(
                req.json(),
                serde_json::json!({ "resume": true, "wait": true })
            );
            assert_eq!(
                req.header("x-agent-interface-profile-id"),
                Some(server.profile_id())
            );

            assert_eq!(said(&harness, &vcx).as_deref(), Some("Resuming coder…"));
            held.release();
            harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
            assert_eq!(said(&harness, &vcx), None);
            harness.close(&mut vcx);
        }

        /// Press Start new in the menu of `coder`.
        fn start_coder(harness: &BrowserHarness, vcx: &mut VisualTestContext) {
            harness
                .window
                .update(vcx, |browser, window, cx| {
                    browser.open_agent_menu("coder", None, point(px(80.0), px(120.0)), window, cx);
                    let ticket = browser.agent_menu.as_ref().unwrap().ticket.clone();
                    let start = AgentAction::Start { resume: false };
                    browser.agent_action(&ticket, start, window, cx);
                })
                .unwrap();
        }

        /// Core says why only to a start that waits for its CLI.
        #[gpui::test]
        fn a_start_from_the_menu_says_why_the_cli_exited(cx: &mut TestAppContext) {
            const WHY: &str = "The CLI exited with status 17.";
            let snapshot = coder_snapshot("offline", None);
            let (harness, mut vcx) = BrowserHarness::start(Some("lc-exited"), true, snapshot, cx);
            let server = harness.server.as_ref().unwrap();
            server.route_fn("POST", "/api/agents/coder/start", |request| {
                FakeReply::ok(if request.json()["wait"] == true {
                    serde_json::json!({ "ok": false, "ready": "exited", "reason": WHY })
                } else {
                    serde_json::json!({
                        "ok": true, "session": "coder", "already_existed": false,
                        "ready": "not_waited"
                    })
                })
            });
            start_coder(&harness, &mut vcx);
            harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
            let why = format!("coder in lc-exited: {WHY}");
            assert_eq!(said(&harness, &vcx), Some(why));
            harness.close(&mut vcx);
        }

        /// A start that worked takes away its own line, late or not, and no other.
        #[gpui::test]
        fn a_start_that_worked_leaves_what_was_said_since(cx: &mut TestAppContext) {
            for (label, newer) in [("lc-up", None), ("lc-up-newer", Some("Something newer."))] {
                let snapshot = coder_snapshot("offline", None);
                let (harness, mut vcx) = BrowserHarness::start(Some(label), true, snapshot, cx);
                let server = harness.server.as_ref().unwrap();
                let up = FakeReply::ok(serde_json::json!({
                    "ok": true, "session": "coder", "already_existed": false, "ready": "ready"
                }));
                let held = server.enqueue_held("POST", "/api/agents/coder/start", up);
                start_coder(&harness, &mut vcx);
                held.wait_arrived();
                vcx.executor()
                    .advance_clock(std::time::Duration::from_secs(11));
                vcx.run_until_parked();
                let still = "Still starting coder. This can take a few minutes.";
                assert_eq!(said(&harness, &vcx).as_deref(), Some(still), "{label}");
                if let Some(newer) = newer {
                    harness
                        .window
                        .update(&mut vcx, |browser, _, _| {
                            browser.save_notice = Some(newer.into());
                        })
                        .unwrap();
                }
                held.release();
                harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
                assert_eq!(said(&harness, &vcx).as_deref(), newer, "{label}");
                harness.close(&mut vcx);
            }
        }

        /// Two profiles can each have an agent of the name. Each start is told for
        /// itself, whichever is slow first and whichever is answered first.
        #[gpui::test]
        fn starts_of_one_name_in_two_profiles_are_told_apart(cx: &mut TestAppContext) {
            const PATH: &str = "/api/agents/coder/start";
            const OTHER: &str = "Starting coder in lc-two…";
            const STILL: &str = "Still starting coder. This can take a few minutes.";
            let up = || {
                FakeReply::ok(serde_json::json!({
                    "ok": true, "session": "coder", "already_existed": false, "ready": "ready"
                }))
            };
            let pass = |vcx: &mut VisualTestContext, seconds| {
                vcx.executor()
                    .advance_clock(std::time::Duration::from_secs(seconds));
                vcx.run_until_parked();
            };
            for (other_first, left) in [(true, STILL), (false, OTHER)] {
                let snapshot = coder_snapshot("offline", None);
                let (harness, mut vcx) = BrowserHarness::start(Some("lc-one"), true, snapshot, cx);
                let server = harness.server.as_ref().unwrap();
                let first = server.enqueue_held("POST", PATH, up());
                start_coder(&harness, &mut vcx);
                first.wait_arrived();
                pass(&mut vcx, 6);

                let other = FakeCore::start("lc-two");
                let second = other.enqueue_held("POST", PATH, up());
                let home = harness
                    .window
                    .update(&mut vcx, |browser, _, _| {
                        let connection = other.connection();
                        let layout = browser.layout.as_mut().unwrap();
                        let home = layout.model().workspace().unwrap().id.clone();
                        layout.navigate_mut(|model| {
                            model.add_workspace("Elsewhere".into());
                            let space = model.workspaces.last_mut().unwrap();
                            space.profile_id = Some(other.profile_id().to_owned());
                        });
                        let space = layout.model().workspace().unwrap().clone();
                        let agents = crate::desktop::agent_status::LiveAgents::for_identity(
                            connection.identity().clone(),
                            coder_snapshot("offline", None),
                        );
                        let roster = (connection.connection_key(), agents);
                        browser.workspace_rosters.insert(space.id.clone(), roster);
                        assert!(browser.workspace_profiles.bind(&space, connection));
                        browser.retire_profile_panes();
                        home
                    })
                    .unwrap();
                start_coder(&harness, &mut vcx);
                second.wait_arrived();
                assert_eq!(said(&harness, &vcx).as_deref(), Some("Starting coder…"));

                // Back, and the first has gone unanswered for long.
                harness
                    .window
                    .update(&mut vcx, |browser, _, _| {
                        let layout = browser.layout.as_mut().unwrap();
                        assert!(layout.navigate_mut(|model| model.choose_workspace(&home)));
                    })
                    .unwrap();
                pass(&mut vcx, 5);
                assert_eq!(said(&harness, &vcx).as_deref(), Some(OTHER));

                let (next, last) = if other_first {
                    (second, first)
                } else {
                    (first, second)
                };
                next.release();
                harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.len() == 1);
                assert_eq!(said(&harness, &vcx).as_deref(), Some(left));
                last.release();
                harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
                assert_eq!(said(&harness, &vcx), None);
                harness.close(&mut vcx);
            }
        }

        /// What the row said before gives way to a start, and is back after it.
        #[gpui::test]
        fn a_start_from_the_menu_is_said_over_an_older_message(cx: &mut TestAppContext) {
            const OLDER: &str = "The layout could not be read.";
            let snapshot = coder_snapshot("offline", None);
            let (harness, mut vcx) = BrowserHarness::start(Some("lc-older"), true, snapshot, cx);
            let server = harness.server.as_ref().unwrap();
            let up = FakeReply::ok(serde_json::json!({
                "ok": true, "session": "coder", "already_existed": false, "ready": "ready"
            }));
            let held = server.enqueue_held("POST", "/api/agents/coder/start", up);
            harness
                .window
                .update(&mut vcx, |browser, _, _| browser.error = Some(OLDER.into()))
                .unwrap();
            assert_eq!(said(&harness, &vcx).as_deref(), Some(OLDER));
            start_coder(&harness, &mut vcx);
            held.wait_arrived();
            assert_eq!(said(&harness, &vcx).as_deref(), Some("Starting coder…"));
            held.release();
            harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
            assert_eq!(said(&harness, &vcx).as_deref(), Some(OLDER));
            harness.close(&mut vcx);
        }

        /// The agent's terminal can be opened before Core has answered, and the row
        /// goes on saying what was asked for.
        #[cfg(debug_assertions)]
        #[gpui::test]
        fn a_menu_opens_the_terminal_while_core_has_yet_to_answer(cx: &mut TestAppContext) {
            let (start, stop) = (AgentAction::Start { resume: false }, AgentAction::Stop);
            for (label, action, verb, state, pending) in [
                ("lc-opens", start, "start", "offline", "Starting coder…"),
                ("lc-opens-stop", stop, "stop", "busy", "Stopping coder…"),
            ] {
                let snapshot = coder_snapshot(state, None);
                let (harness, mut vcx) = BrowserHarness::start(Some(label), true, snapshot, cx);
                let server = harness.server.as_ref().unwrap();
                let done = FakeReply::ok(serde_json::json!({
                    "ok": true, "session": "coder", "already_existed": false, "ready": "ready"
                }));
                let path = format!("/api/agents/coder/{verb}");
                let held = server.enqueue_held("POST", &path, done);
                let open_menu = |vcx: &mut VisualTestContext| {
                    harness
                        .window
                        .update(vcx, |browser, window, cx| {
                            let at = point(px(80.0), px(120.0));
                            browser.open_agent_menu("coder", None, at, window, cx);
                            browser.agent_menu.as_ref().unwrap().ticket.clone()
                        })
                        .unwrap()
                };
                let ticket = open_menu(&mut vcx);
                harness
                    .window
                    .update(&mut vcx, |browser, window, cx| {
                        browser.agent_action(&ticket, action, window, cx);
                    })
                    .unwrap();
                held.wait_arrived();
                let mut runs = Snapshot::default();
                let listed = serde_json::json!({ "items": [{
                    "name": "coder", "state": "busy", "state_source": "push", "online": true,
                    "machine": { "id": "other-machine", "name": "laptop" },
                }] });
                runs.update(listed.to_string().as_bytes());
                harness.agents.as_ref().unwrap().update(runs);
                open_menu(&mut vcx);
                vcx.refresh().unwrap();
                // Whether the menu is open, and whether it asks before it stops.
                let menu = |vcx: &VisualTestContext| {
                    harness
                        .window
                        .read_with(vcx, |browser, _| {
                            browser.agent_menu.as_ref().map(|menu| menu.confirming_stop)
                        })
                        .unwrap()
                };
                click(&mut vcx, "agent-action-stop");
                let asks = verb == "start";
                assert_eq!(menu(&vcx), Some(asks), "{label}: Stop waits for a stop");
                click(&mut vcx, "agent-action-open");
                assert_eq!(menu(&vcx), None, "{label}: Open terminal does not");
                harness.wait_until(&mut vcx, |browser| {
                    let pane = browser.layout.as_ref().unwrap().model().pane();
                    let shown = pane.and_then(|pane| pane.attachment.as_ref());
                    shown.is_some_and(|shown| {
                        shown.session == "coder"
                            && shown.remote_profile.as_deref() == Some(server.profile_id())
                    })
                });
                assert_eq!(said(&harness, &vcx).as_deref(), Some(pending), "{label}");
                held.release();
                harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
                harness.close(&mut vcx);
            }
        }

        /// Core keeps the answer to a start until the CLI is at its prompt, and carries
        /// out a stop asked for meanwhile right after it.
        #[cfg(debug_assertions)]
        #[gpui::test]
        fn an_agent_that_still_starts_can_be_stopped_from_its_menu(cx: &mut TestAppContext) {
            #[derive(Clone, Copy, PartialEq)]
            enum Answered {
                /// While the menu asks whether to stop.
                Asked,
                /// While the stop is out.
                Stopping,
                /// After the stop.
                Stopped,
            }
            use Answered::{Asked, Stopped, Stopping};

            const WHY: &str = "The CLI exited with status 17.";
            for (label, came_up, answered) in [
                ("lc-stop-asked-up", true, Asked),
                ("lc-stop-asked-exited", false, Asked),
                ("lc-stop-up", true, Stopping),
                ("lc-stop-exited", false, Stopping),
                ("lc-stop-late", false, Stopped),
            ] {
                let snapshot = coder_snapshot("offline", None);
                let (harness, mut vcx) = BrowserHarness::start(Some(label), true, snapshot, cx);
                let server = harness.server.as_ref().unwrap();
                let answer = if came_up {
                    serde_json::json!({
                        "ok": true, "session": "coder", "already_existed": false, "ready": "ready"
                    })
                } else {
                    serde_json::json!({ "ok": false, "ready": "exited", "reason": WHY })
                };
                let path = "/api/agents/coder/start";
                let start = server.enqueue_held("POST", path, FakeReply::ok(answer));
                let done = FakeReply::ok(serde_json::json!({"session": "coder", "ok": true}));
                let stop = server.enqueue_held("POST", "/api/agents/coder/stop", done);
                let key = (server.profile_id().to_owned(), "coder".to_owned());
                start_coder(&harness, &mut vcx);
                start.wait_arrived();
                let listed = serde_json::json!({ "items": [{
                    "name": "coder", "state": "busy", "state_source": "push", "online": true,
                }] });
                let mut runs = Snapshot::default();
                runs.update(listed.to_string().as_bytes());
                harness.agents.as_ref().unwrap().update(runs);
                let open_menu = |vcx: &mut VisualTestContext| {
                    harness
                        .window
                        .update(vcx, |browser, window, cx| {
                            let at = point(px(80.0), px(120.0));
                            browser.open_agent_menu("coder", None, at, window, cx);
                        })
                        .unwrap();
                    vcx.refresh().unwrap();
                };
                let asks = |vcx: &mut VisualTestContext| {
                    vcx.debug_bounds("agent-action-stop-confirm").is_some()
                };
                open_menu(&mut vcx);
                click(&mut vcx, "agent-action-stop");
                assert!(asks(&mut vcx), "{label}: Stop can be chosen");
                let mut start = Some(start);
                if answered == Asked {
                    start.take().unwrap().release();
                    harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
                    vcx.refresh().unwrap();
                    // Only an agent that came up is still to be stopped.
                    assert_eq!(asks(&mut vcx), came_up, "{label}: the question");
                    let held = harness.window.read_with(&vcx, |browser, _| {
                        browser.agent_menu.as_ref().map(|menu| menu.in_flight.any())
                    });
                    assert_eq!(held.unwrap(), came_up.then_some(false), "{label}: Restart");
                }
                if answered == Asked && !came_up {
                    let why = format!("coder in {label}: {WHY}");
                    assert_eq!(said(&harness, &vcx), Some(why));
                    harness.close(&mut vcx);
                    continue;
                }
                click(&mut vcx, "agent-action-stop-confirm");
                stop.wait_arrived();
                open_menu(&mut vcx);
                click(&mut vcx, "agent-action-stop");
                assert!(!asks(&mut vcx), "{label}: one stop at a time");
                if answered == Stopping {
                    start.take().unwrap().release();
                    harness.wait_until(&mut vcx, |b| {
                        !b.agent_actions_in_flight.of(&key).start_is_out()
                    });
                }
                let pending = said(&harness, &vcx);
                assert_eq!(pending.as_deref(), Some("Stopping coder…"), "{label}");
                stop.release();
                let done = format!("coder in {label}: Stopped coder.");
                harness.wait_until(&mut vcx, |b| b.save_notice.as_ref() == Some(&done));
                if let Some(start) = start {
                    start.release();
                }
                harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
                assert_eq!(said(&harness, &vcx), Some(done), "{label}");
                harness.close(&mut vcx);
            }
        }

        /// A stop could reach Core before the start until the agent is known to have come
        /// up since, which one that ran already as the start was chosen is not. And a
        /// menu that still offers the start goes with the answer.
        #[cfg(debug_assertions)]
        #[gpui::test]
        fn a_stop_waits_for_a_start_that_core_may_not_have_yet(cx: &mut TestAppContext) {
            let list = |state: &str, online: bool| {
                let listed = serde_json::json!({ "items": [{
                    "name": "coder", "state": state, "online": online,
                    "machine": { "id": "other-machine", "name": "laptop" },
                }] });
                let machines = serde_json::json!({ "machines": [{
                    "id": "other-machine", "name": "laptop", "home": false, "state": "online",
                }] });
                let mut snapshot = Snapshot::default();
                snapshot.update(listed.to_string().as_bytes());
                snapshot.update_machines(Some(machines.to_string().as_bytes()));
                snapshot
            };
            let up = serde_json::json!({
                "ok": true, "session": "coder", "already_existed": false, "ready": "ready"
            });
            // Whether the agent came up by itself under the open menu, before the press.
            for (label, ran) in [("lc-unheard", false), ("lc-ran", true)] {
                let unknown = list("unknown", false);
                let (harness, mut vcx) = BrowserHarness::start(Some(label), true, unknown, cx);
                let server = harness.server.as_ref().unwrap();
                let agents = harness.agents.as_ref().unwrap();
                let path = "/api/agents/coder/start";
                let start = server.enqueue_held("POST", path, FakeReply::ok(up.clone()));
                let open_menu = |vcx: &mut VisualTestContext| {
                    harness
                        .window
                        .update(vcx, |browser, window, cx| {
                            let at = point(px(80.0), px(120.0));
                            browser.open_agent_menu("coder", None, at, window, cx);
                        })
                        .unwrap();
                    vcx.refresh().unwrap();
                };
                open_menu(&mut vcx);
                if ran {
                    agents.update(list("busy", true));
                }
                click(&mut vcx, "agent-action-start");
                start.wait_arrived();
                open_menu(&mut vcx);
                let offers = vcx.debug_bounds("agent-action-start").is_some();
                click(&mut vcx, "agent-action-stop");
                let asks = vcx.debug_bounds("agent-action-stop-confirm").is_some();
                agents.update(list("busy", true));
                start.release();
                harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
                let open = harness
                    .window
                    .read_with(&vcx, |b, _| b.agent_menu.is_some());
                harness.close(&mut vcx);
                // One that ran as it was opened still holds.
                assert_eq!((offers, asks, open.unwrap()), (!ran, false, ran), "{label}");
            }
        }

        /// Core can take minutes to answer a start from the menu.
        #[gpui::test]
        fn an_unanswered_start_from_the_menu_says_that_it_goes_on(cx: &mut TestAppContext) {
            const WHY: &str = "The agent's machine did not prepare the launch.";
            let snapshot = coder_snapshot("offline", None);
            let (harness, mut vcx) = BrowserHarness::start(Some("lc-slow"), true, snapshot, cx);
            let server = harness.server.as_ref().unwrap();
            let refused = serde_json::json!({
                "ok": false, "session": "coder", "already_existed": false,
                "ready": "not_waited", "reason": WHY,
            });
            let path = "/api/agents/coder/start";
            let held = server.enqueue_held("POST", path, FakeReply::ok(refused));
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.open_agent_menu("coder", None, point(px(80.0), px(120.0)), window, cx);
                    let ticket = browser.agent_menu.as_ref().unwrap().ticket.clone();
                    let start = AgentAction::Start { resume: true };
                    browser.agent_action(&ticket, start, window, cx);
                })
                .unwrap();
            held.wait_arrived();
            let notice = |vcx: &VisualTestContext| said(&harness, vcx).unwrap_or_default();
            let first = notice(&vcx);
            let slow = std::time::Duration::from_secs(11);
            vcx.executor().advance_clock(slow);
            vcx.run_until_parked();
            let still = notice(&vcx);
            held.release();
            harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
            let answered = notice(&vcx);
            harness.close(&mut vcx);
            assert_eq!(first, "Resuming coder…");
            assert_eq!(still, "Still resuming coder. This can take a few minutes.");
            assert_eq!(answered, format!("coder in lc-slow: {WHY}"));
        }

        /// Another workspace's status row may speak of an agent of the same name.
        #[gpui::test]
        fn an_unanswered_start_names_its_profile_in_another_workspace(cx: &mut TestAppContext) {
            let snapshot = coder_snapshot("offline", None);
            let (harness, mut vcx) =
                BrowserHarness::start(Some("lc-slow-other"), true, snapshot, cx);
            let server = harness.server.as_ref().unwrap();
            let refused = FakeReply::refused(409, "start_refused", "Its folder is gone.");
            let held = server.enqueue_held("POST", "/api/agents/coder/start", refused);
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.open_agent_menu("coder", None, point(px(80.0), px(120.0)), window, cx);
                    let ticket = browser.agent_menu.as_ref().unwrap().ticket.clone();
                    let start = AgentAction::Start { resume: false };
                    browser.agent_action(&ticket, start, window, cx);
                })
                .unwrap();
            go_elsewhere(&harness, &mut vcx);
            held.wait_arrived();
            let slow = std::time::Duration::from_secs(11);
            vcx.executor().advance_clock(slow);
            vcx.run_until_parked();
            let notice = said(&harness, &vcx);
            held.release();
            harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
            harness.close(&mut vcx);
            let still = "Still starting coder in lc-slow-other. This can take a few minutes.";
            assert_eq!(notice.as_deref(), Some(still));
        }

        /// Whoever has the name by the time Core hears of it is not started or
        /// restarted instead of the agent whose menu it was.
        #[gpui::test]
        fn agent_start_and_restart_name_the_agent_of_the_menu(cx: &mut TestAppContext) {
            let reg = "019a7b201f007a528b136c4d2e9f0a17";
            let listed = ["agent_start_restart_registration_v1"];
            let core = FakeCore::start_listing("lc-names", &listed);
            let snapshot = coder_snapshot("offline", None);
            let (harness, mut vcx) = BrowserHarness::start_on(Some(core), true, snapshot, cx);
            let server = harness.server.as_ref().unwrap();
            for (action, path, sent) in [
                (
                    AgentAction::Start { resume: true },
                    "/api/agents/coder/start",
                    serde_json::json!({
                        "resume": true, "wait": true, "expected_registration_id": reg
                    }),
                ),
                (
                    AgentAction::Restart { resume: false },
                    "/api/agents/coder/restart",
                    serde_json::json!({
                        "resume": false, "start": true, "expected_registration_id": reg
                    }),
                ),
            ] {
                let changed = "coder is another agent now.";
                let refused = FakeReply::refused(409, "registration_changed", changed);
                server.route("POST", path, refused);
                let cursor = server.request_cursor();
                harness
                    .window
                    .update(&mut vcx, |browser, window, cx| {
                        let at = point(px(80.0), px(120.0));
                        // As its row was drawn; the roster lists it no more.
                        browser.open_agent_menu("coder", Some(reg.into()), at, window, cx);
                        let ticket = browser.agent_menu.as_ref().unwrap().ticket.clone();
                        browser.agent_action(&ticket, action, window, cx);
                    })
                    .unwrap();
                assert_eq!(server.wait_for_request(cursor, "POST", path).json(), sent);
                harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
                let answer = format!("coder in lc-names: {changed}");
                assert_eq!(said(&harness, &vcx), Some(answer));
            }
            harness.close(&mut vcx);
        }

        /// Core's history of the restarts of `coder`.
        const RESTARTS: &str = "/api/agents/coder/restarts?limit=10&cursor=start";

        mod restarts;

        /// Choose Restart in the menu of `coder`.
        fn choose_restart(harness: &BrowserHarness, vcx: &mut gpui::VisualTestContext) {
            restart_agent(harness, vcx, "coder");
        }

        fn restart_agent(harness: &BrowserHarness, vcx: &mut VisualTestContext, name: &str) {
            harness
                .window
                .update(vcx, |browser, window, cx| {
                    browser.open_agent_menu(name, None, point(px(80.0), px(120.0)), window, cx);
                    let ticket = browser.agent_menu.as_ref().unwrap().ticket.clone();
                    let restart = AgentAction::Restart { resume: false };
                    browser.agent_action(&ticket, restart, window, cx);
                })
                .unwrap();
        }

        /// Core's answer to a restart that it takes as number `id`.
        fn taken(id: i64) -> FakeReply {
            FakeReply::ok(serde_json::json!({ "id": id, "status": "pending" }))
        }

        /// One restart in Core's history.
        fn listed(id: i64, status: &str, reason: Option<&str>) -> serde_json::Value {
            serde_json::json!({ "id": id, "status": status, "result": { "reason": reason } })
        }

        /// Restart `coder`, which Core takes as number 7.
        fn restart_coder(
            label: &'static str,
            cx: &mut TestAppContext,
        ) -> (BrowserHarness, gpui::VisualTestContext) {
            let (harness, mut vcx) =
                BrowserHarness::start(Some(label), true, coder_snapshot("busy", None), cx);
            let server = harness.server.as_ref().unwrap();
            server.route("POST", "/api/agents/coder/restart", taken(7));
            choose_restart(&harness, &mut vcx);
            harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
            (harness, vcx)
        }

        /// What the window says of agents.
        fn said(harness: &BrowserHarness, vcx: &gpui::VisualTestContext) -> Option<String> {
            harness
                .window
                .read_with(vcx, |b, _| b.message().or_else(|| b.under_way()))
                .unwrap()
        }

        /// Let the time pass after which Core is asked, and give what is said then.
        fn asked_again(
            harness: &BrowserHarness,
            vcx: &mut gpui::VisualTestContext,
        ) -> Option<String> {
            vcx.executor()
                .advance_clock(std::time::Duration::from_secs(5));
            vcx.run_until_parked();
            said(harness, vcx)
        }

        fn go_elsewhere(harness: &BrowserHarness, vcx: &mut gpui::VisualTestContext) {
            harness
                .window
                .update(vcx, |browser, _, _| {
                    let layout = browser.layout.as_mut().unwrap();
                    layout.navigate_mut(|model| model.add_workspace("Elsewhere".into()));
                })
                .unwrap();
        }

        #[gpui::test]
        fn a_restart_from_the_panel_says_how_it_ended(cx: &mut TestAppContext) {
            let offline = Some("Its machine went offline.");
            let (worked, failed) = (listed(7, "completed", None), listed(7, "failed", offline));
            for (label, ended, away, end) in [
                ("lc-worked", vec![worked.clone()], false, None),
                ("lc-not-kept", vec![], false, None),
                (
                    "lc-failed",
                    vec![failed.clone()],
                    false,
                    Some("coder in lc-failed: Its machine went offline."),
                ),
                (
                    "lc-no-reason",
                    vec![listed(7, "failed", None)],
                    false,
                    Some("coder in lc-no-reason couldn't be restarted."),
                ),
                // The person went to another workspace and got another notice.
                (
                    "lc-worked-away",
                    vec![worked],
                    true,
                    Some("Something newer."),
                ),
                (
                    "lc-failed-away",
                    vec![failed],
                    true,
                    Some("coder in lc-failed-away: Its machine went offline."),
                ),
            ] {
                let (harness, mut vcx) = restart_coder(label, cx);
                let server = harness.server.as_ref().unwrap();
                let pending = serde_json::json!({ "items": [listed(7, "pending", None)], "next_cursor": null });
                server.enqueue("GET", RESTARTS, FakeReply::ok(pending));
                let page = serde_json::json!({ "items": ended, "next_cursor": null });
                server.route("GET", RESTARTS, FakeReply::ok(page));
                let cursor = server.request_cursor();
                let asked = || {
                    let requests = server.requests().split_off(cursor);
                    requests.iter().filter(|req| req.path == RESTARTS).count()
                };

                let notice = asked_again(&harness, &mut vcx);
                assert_eq!(notice.as_deref(), Some("Restarting coder…"), "{label}");
                assert_eq!(asked(), 1, "{label}");
                if away {
                    go_elsewhere(&harness, &mut vcx);
                    let notice = said(&harness, &vcx);
                    assert_eq!(notice, Some(format!("Restarting coder in {label}…")));
                    harness
                        .window
                        .update(&mut vcx, |browser, _, _| {
                            browser.save_notice = Some("Something newer.".into());
                        })
                        .unwrap();
                }
                let notice = asked_again(&harness, &mut vcx);
                assert_eq!(notice.as_deref(), end, "{label}");
                asked_again(&harness, &mut vcx);
                assert_eq!(asked(), 2, "{label}: nobody asks after its end");
                harness.close(&mut vcx);
            }
        }

        /// Core takes a second restart as soon as the first has ended, before the
        /// window has asked about that one.
        #[gpui::test]
        fn a_restart_from_the_panel_does_not_end_the_next_one(cx: &mut TestAppContext) {
            for (label, first, second, end) in [
                (
                    "lc-twice",
                    listed(7, "completed", None),
                    listed(8, "failed", Some("No room.")),
                    Some("coder in lc-twice: No room."),
                ),
                // What the second try mended is not told any more.
                (
                    "lc-mended",
                    listed(7, "failed", Some("No room.")),
                    listed(8, "completed", None),
                    None,
                ),
            ] {
                let (harness, mut vcx) = restart_coder(label, cx);
                let server = harness.server.as_ref().unwrap();
                let held = server.enqueue_held("POST", "/api/agents/coder/restart", taken(8));
                let history = serde_json::json!({ "items": [listed(8, "pending", None), first], "next_cursor": null });
                server.route("GET", RESTARTS, FakeReply::ok(history));
                choose_restart(&harness, &mut vcx);
                held.wait_arrived();
                let notice = asked_again(&harness, &mut vcx);
                assert_eq!(notice.as_deref(), Some("Restarting coder…"), "{label}");
                held.release();
                harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());

                for _ in 0..2 {
                    let notice = asked_again(&harness, &mut vcx);
                    assert_eq!(notice.as_deref(), Some("Restarting coder…"), "{label}");
                }
                let history = serde_json::json!({ "items": [second, first], "next_cursor": null });
                server.route("GET", RESTARTS, FakeReply::ok(history));
                let notice = asked_again(&harness, &mut vcx);
                assert_eq!(notice.as_deref(), end, "{label}");
                harness.close(&mut vcx);
            }
        }

        #[gpui::test]
        fn a_restart_from_the_panel_taken_late_leaves_a_newer_notice(cx: &mut TestAppContext) {
            let (harness, mut vcx) =
                BrowserHarness::start(Some("lc-late"), true, coder_snapshot("busy", None), cx);
            let server = harness.server.as_ref().unwrap();
            let held = server.enqueue_held("POST", "/api/agents/coder/restart", taken(7));
            let history =
                serde_json::json!({ "items": [listed(7, "completed", None)], "next_cursor": null });
            server.route("GET", RESTARTS, FakeReply::ok(history));
            choose_restart(&harness, &mut vcx);
            held.wait_arrived();
            harness
                .window
                .update(&mut vcx, |browser, _, _| {
                    browser.save_notice = Some("Something newer.".into());
                })
                .unwrap();
            held.release();
            harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
            for _ in 0..2 {
                assert_eq!(said(&harness, &vcx).as_deref(), Some("Something newer."));
                asked_again(&harness, &mut vcx);
            }
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn a_restart_whose_end_cannot_be_read_is_given_up(cx: &mut TestAppContext) {
            let (harness, mut vcx) = restart_coder("lc-unread", cx);
            let server = harness.server.as_ref().unwrap();
            let refused = FakeReply::refused(503, "unavailable", "Try again later.");
            server.route("GET", RESTARTS, refused);
            for _ in 0..23 {
                let notice = asked_again(&harness, &mut vcx);
                assert_eq!(notice.as_deref(), Some("Restarting coder…"));
            }
            let unknown = agent_interface_roster::lifecycle::ActionOutcome::Unknown.message();
            let notice = asked_again(&harness, &mut vcx);
            assert_eq!(notice, Some(format!("coder in lc-unread: {unknown}")));
            harness.close(&mut vcx);
        }

        #[cfg(debug_assertions)]
        fn click(vcx: &mut gpui::VisualTestContext, selector: &'static str) {
            let at = vcx.debug_bounds(selector).expect(selector).center();
            vcx.simulate_click(at, gpui::Modifiers::none());
            vcx.refresh().unwrap();
        }

        #[cfg(debug_assertions)]
        #[gpui::test]
        fn agent_stop_sends_registration_query_and_surfaces_cleanup(cx: &mut TestAppContext) {
            let reg = "019a7b201f007a528b136c4d2e9f0a17";
            let (harness, mut vcx) =
                BrowserHarness::start(Some("lc-stop"), true, coder_snapshot("busy", Some(reg)), cx);
            let server = harness.server.as_ref().unwrap();
            let expected_path = format!("/api/agents/coder/stop?expected_registration_id={reg}");
            let cleanup = serde_json::json!({"session": "coder", "ok": true, "cleaned_up": true});
            server.route("POST", &expected_path, FakeReply::ok(cleanup));
            let cursor = server.request_cursor();
            let posts = || {
                let requests = server.requests().split_off(cursor);
                requests.iter().filter(|req| req.method == "POST").count()
            };

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.open_agent_menu("coder", None, point(px(80.0), px(120.0)), window, cx);
                })
                .unwrap();
            vcx.refresh().unwrap();
            click(&mut vcx, "agent-action-stop");
            assert_eq!(posts(), 0, "Stop alone only asks");

            click(&mut vcx, "agent-action-stop-confirm");
            server.wait_for_request(cursor, "POST", &expected_path);
            harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
            assert_eq!(posts(), 1);
            let notice = harness
                .window
                .read_with(&vcx, |b, _| b.save_notice.clone())
                .unwrap();
            assert_eq!(
                notice.as_deref(),
                Some("coder in lc-stop: Cleared the previous session record for coder.")
            );
            harness.close(&mut vcx);
        }

        /// The home lists an agent as stopped, or as not known, until its machine
        /// has reported it. It may run, so its menu says that nobody knows and goes
        /// on asking whether to stop it. Beside that it offers a start only while
        /// the home itself says that it does not know, of an agent on a machine
        /// that is connected: that can last, and the person has no other way.
        #[cfg(debug_assertions)]
        #[gpui::test]
        fn the_menu_of_an_agent_that_may_run_offers_a_start_only_on_a_connected_machine(
            cx: &mut TestAppContext,
        ) {
            let (unread, online, offline) = (None, Some("online"), Some("offline"));
            // The state of the agent, its source, and whether the home has it online.
            let silent = ("offline", "default", false);
            let unknown = ("unknown", "default", false);
            let runs = ("unknown", "default", true);
            let stopped = ("offline", "push", false);
            let mut wrong = Vec::new();
            // Whether it is on the profile's own machine, and how its machine is
            // listed; then whether its menu offers a start, offers its terminal and
            // Stop, and says that nobody knows. At the last three, Core says that the
            // tmux on this machine does not fit together.
            for (label, own, listed, agent, [start, open, line]) in [
                ("lc-silent", false, unread, silent, [false, true, true]),
                ("lc-unread", false, unread, unknown, [false, true, true]),
                ("lc-unknown", false, online, unknown, [true, true, true]),
                ("lc-own", true, unread, unknown, [true, true, true]),
                ("lc-away", false, offline, unknown, [false, true, true]),
                ("lc-online", true, unread, runs, [false, true, false]),
                ("lc-stopped", false, unread, stopped, [true, false, false]),
                ("lc-tmux", true, unread, unknown, [false, true, true]),
                ("lc-tmux-other", false, online, unknown, [true, true, true]),
                ("lc-tmux-off", true, unread, stopped, [true, false, false]),
            ] {
                let (state, source, online) = agent;
                let machine = if own {
                    format!("machine-{label}")
                } else {
                    "other-machine".into()
                };
                let mut snapshot = Snapshot::default();
                let agents = serde_json::json!({ "items": [{
                    "name": "coder", "state": state, "state_source": source, "online": online,
                    "machine": { "id": machine, "name": "laptop" },
                }] });
                snapshot.update(agents.to_string().as_bytes());
                let machines = listed.map(|listed| {
                    serde_json::json!({ "machines": [{
                        "id": machine, "name": "laptop", "home": false, "state": listed,
                        "last_seen": "2026-01-01T00:00:00Z",
                    }] })
                    .to_string()
                });
                snapshot.update_machines(machines.as_ref().map(|text| text.as_bytes()));
                let (harness, mut vcx) = BrowserHarness::start(Some(label), true, snapshot, cx);
                let agents = harness.agents.as_ref().unwrap();
                if label.starts_with("lc-tmux") {
                    let said = "The tmux server here is of another version.";
                    agents.set_tmux_mismatch(Some(said.into()));
                }
                harness
                    .window
                    .update(&mut vcx, |browser, window, cx| {
                        browser.open_agent_menu(
                            "coder",
                            None,
                            point(px(80.0), px(120.0)),
                            window,
                            cx,
                        );
                    })
                    .unwrap();
                vcx.refresh().unwrap();
                let drawn = [
                    "agent-action-resume",
                    "agent-action-start",
                    "agent-action-open",
                    "agent-action-stop",
                    "agent-menu-silence",
                ]
                .map(|selector| vcx.debug_bounds(selector).is_some());
                if drawn != [start, start, open, open, line] {
                    wrong.push((label, drawn));
                }
                if drawn[3] {
                    click(&mut vcx, "agent-action-stop");
                    let asks = harness
                        .window
                        .update(&mut vcx, |browser, _, _| {
                            browser.follow_agent_stop();
                            browser.agent_menu.as_ref().unwrap().confirming_stop
                        })
                        .unwrap();
                    assert!(asks, "{label}");
                }
                harness.close(&mut vcx);
            }
            assert!(
                wrong.is_empty(),
                "resume, start, open, stop, line: {wrong:?}"
            );
        }

        /// "Stop agent" takes the place of Stop, under the second press of a
        /// double click.
        #[cfg(debug_assertions)]
        #[gpui::test]
        fn a_double_click_on_stop_in_the_agents_menu_only_asks(cx: &mut TestAppContext) {
            use crate::desktop::scenarios::press;

            let reg = "019a7b201f007a528b136c4d2e9f0a17";
            let snapshot = coder_snapshot("busy", Some(reg));
            let (harness, mut vcx) =
                BrowserHarness::start(Some("lc-stop-twice"), true, snapshot, cx);
            let server = harness.server.as_ref().unwrap();
            let path = format!("/api/agents/coder/stop?expected_registration_id={reg}");
            let cleanup = serde_json::json!({"session": "coder", "ok": true, "cleaned_up": true});
            server.route("POST", &path, FakeReply::ok(cleanup));
            let cursor = server.request_cursor();
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.open_agent_menu("coder", None, point(px(80.0), px(120.0)), window, cx);
                })
                .unwrap();
            vcx.refresh().unwrap();

            let stop = vcx.debug_bounds("agent-action-stop").expect("Stop");
            let stop = stop.center();
            for clicks in [1, 2] {
                press(&mut vcx, stop, clicks);
            }
            // One that was sent has its answer then.
            harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
            let requests = server.requests().split_off(cursor);
            let posts = requests.iter().filter(|req| req.method == "POST").count();
            assert_eq!(posts, 0, "the second press is no answer");
            let question = vcx.debug_bounds("agent-action-stop-confirm");
            assert!(question.is_some_and(|question| question.contains(&stop)));
            harness.close(&mut vcx);
        }

        /// A menu opened while a request about its agent runs takes no other, and shows
        /// what the agent did before. It goes with Core's answer; the next one is of use.
        #[gpui::test]
        fn a_menu_opened_during_a_request_goes_with_the_answer(cx: &mut TestAppContext) {
            let refused = FakeReply::refused(409, "conflict", "A restart is under way.");
            for (label, open, answer, stays) in [
                ("lc-freed", "coder", taken(7), false),
                ("lc-freed-refused", "coder", refused, false),
                ("lc-freed-other", "reviewer", taken(7), true),
            ] {
                let mut snapshot = coder_snapshot("busy", None);
                snapshot.states.insert("reviewer".into(), "busy".into());
                let (harness, mut vcx) = BrowserHarness::start(Some(label), true, snapshot, cx);
                let server = harness.server.as_ref().unwrap();
                let held = server.enqueue_held("POST", "/api/agents/coder/restart", answer);
                let menu_of = |vcx: &mut VisualTestContext, name: &str| {
                    harness
                        .window
                        .update(vcx, |browser, window, cx| {
                            let at = point(px(80.0), px(120.0));
                            browser.open_agent_menu(name, None, at, window, cx);
                            browser.agent_menu.as_ref().unwrap().in_flight.any()
                        })
                        .unwrap()
                };
                choose_restart(&harness, &mut vcx);
                held.wait_arrived();
                let waits = menu_of(&mut vcx, open);
                held.release();
                harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
                let still = harness
                    .window
                    .read_with(&vcx, |b, _| b.agent_menu.is_some());
                let waits_again = menu_of(&mut vcx, open);
                harness.close(&mut vcx);
                assert_eq!((waits, waits_again), (!stays, false), "{label}");
                assert_eq!(still.unwrap(), stays, "{label}");
            }
        }

        /// The answer about one agent can replace the words about another.
        #[gpui::test]
        fn answers_about_two_agents_name_the_agent_they_are_about(cx: &mut TestAppContext) {
            for (label, action, path) in [
                ("lc-two", AgentAction::Start { resume: false }, "start"),
                (
                    "lc-two-again",
                    AgentAction::Restart { resume: false },
                    "restart",
                ),
            ] {
                let mut snapshot = coder_snapshot("offline", None);
                snapshot.states.insert("reviewer".into(), "offline".into());
                let (harness, mut vcx) = BrowserHarness::start(Some(label), true, snapshot, cx);
                let server = harness.server.as_ref().unwrap();
                let both = [
                    ("coder", "Its folder is gone."),
                    ("reviewer", "Its CLI is missing."),
                ];
                let held = both.map(|(name, why)| {
                    let refused = FakeReply::refused(409, "start_refused", why);
                    let path = format!("/api/agents/{name}/{path}");
                    let held = server.enqueue_held("POST", &path, refused);
                    harness
                        .window
                        .update(&mut vcx, |browser, window, cx| {
                            let at = point(px(80.0), px(120.0));
                            browser.open_agent_menu(name, None, at, window, cx);
                            let ticket = browser.agent_menu.as_ref().unwrap().ticket.clone();
                            browser.agent_action(&ticket, action, window, cx);
                        })
                        .unwrap();
                    held.wait_arrived();
                    held
                });
                for (at, (held, (name, why))) in held.into_iter().zip(both).enumerate() {
                    held.release();
                    harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.len() == 1 - at);
                    let notice = said(&harness, &vcx);
                    assert_eq!(notice, Some(format!("{name} in {label}: {why}")));
                }
                harness.close(&mut vcx);
            }
        }

        #[cfg(debug_assertions)]
        #[gpui::test]
        fn a_stop_question_does_not_carry_over_to_another_agent(cx: &mut TestAppContext) {
            let mut snapshot = coder_snapshot("busy", None);
            snapshot.states.insert("reviewer".into(), "busy".into());
            let (harness, mut vcx) =
                BrowserHarness::start(Some("lc-stop-asked"), true, snapshot, cx);
            let open = |vcx: &mut gpui::VisualTestContext, name: &str| {
                harness
                    .window
                    .update(vcx, |browser, window, cx| {
                        browser.open_agent_menu(name, None, point(px(80.0), px(120.0)), window, cx);
                    })
                    .unwrap();
                vcx.refresh().unwrap();
            };

            open(&mut vcx, "coder");
            click(&mut vcx, "agent-action-stop");
            assert!(vcx.debug_bounds("agent-action-stop-confirm").is_some());
            // Neither another agent's menu nor the first one's, reopened, asks.
            for name in ["reviewer", "coder"] {
                open(&mut vcx, name);
                assert!(vcx.debug_bounds("agent-action-stop").is_some(), "{name}");
                assert!(
                    vcx.debug_bounds("agent-action-stop-confirm").is_none(),
                    "{name}"
                );
            }
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn a_refused_stop_is_still_shown_after_a_workspace_switch(cx: &mut TestAppContext) {
            let reg = "019a7b201f007a528b136c4d2e9f0a17";
            let (harness, mut vcx) = BrowserHarness::start(
                Some("lc-moved"),
                true,
                coder_snapshot("busy", Some(reg)),
                cx,
            );
            let server = harness.server.as_ref().unwrap();
            server.route(
                "POST",
                &format!("/api/agents/coder/stop?expected_registration_id={reg}"),
                FakeReply::refused(409, "conflict", "A restart is under way."),
            );

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.open_agent_menu("coder", None, point(px(80.0), px(120.0)), window, cx);
                    let ticket = browser.agent_menu.as_ref().unwrap().ticket.clone();
                    browser.agent_action(&ticket, AgentAction::Stop, window, cx);
                    // Before Core's answer is applied, another workspace is chosen.
                    browser
                        .layout
                        .as_mut()
                        .unwrap()
                        .navigate_mut(|model| model.add_workspace("Elsewhere".into()));
                })
                .unwrap();

            harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
            let notice = harness
                .window
                .read_with(&vcx, |b, _| b.save_notice.clone())
                .unwrap();
            assert_eq!(
                notice.as_deref(),
                Some("coder in lc-moved: A restart is under way.")
            );
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn close_finished_swarm_tabs_closes_tab_when_swarm_vanishes_from_full_read(
            cx: &mut TestAppContext,
        ) {
            let mut running = Snapshot {
                swarms_read: true,
                swarms: vec![Swarm {
                    name: "sw-1".into(),
                    initiator: "lead".into(),
                    members: vec!["coder".into()],
                    integration: None,
                }],
                ..Snapshot::default()
            };
            running.states.insert("lead".into(), "busy".into());
            running.states.insert("coder".into(), "busy".into());

            let (harness, mut vcx) = BrowserHarness::start(Some("lc-swarm"), true, running, cx);

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let target = browser.creation_target();
                    browser.open_swarm_tab(
                        ("lead", "sw-1", &["coder".into()]),
                        target.as_ref(),
                        window,
                        cx,
                    );
                })
                .unwrap();
            harness.wait_for_save(&mut vcx);
            assert!(
                harness
                    .reload_model()
                    .workspace()
                    .unwrap()
                    .tabs
                    .iter()
                    .any(|tab| tab.name == "sw-1")
            );

            // A full roster read with no active swarms triggers closing the swarm tab.
            harness.agents.as_ref().unwrap().update(Snapshot {
                swarms_read: true,
                swarms: Vec::new(),
                ..Snapshot::default()
            });
            let closed = harness
                .window
                .update(&mut vcx, |browser, _, cx| {
                    browser.close_finished_swarm_tabs(cx)
                })
                .unwrap();
            assert!(closed);
            harness.wait_for_save(&mut vcx);

            assert!(
                !harness
                    .reload_model()
                    .workspace()
                    .unwrap()
                    .tabs
                    .iter()
                    .any(|tab| tab.name == "sw-1")
            );
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn close_finished_swarm_tabs_keeps_tab_when_roster_is_unavailable(cx: &mut TestAppContext) {
            let running = Snapshot {
                swarms_read: true,
                swarms: vec![Swarm {
                    name: "sw-unavail".into(),
                    initiator: "lead".into(),
                    members: vec!["coder".into()],
                    integration: None,
                }],
                ..Snapshot::default()
            };
            let (harness, mut vcx) =
                BrowserHarness::start(Some("lc-sw-unavail"), true, running, cx);

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let target = browser.creation_target();
                    browser.open_swarm_tab(
                        ("lead", "sw-unavail", &["coder".into()]),
                        target.as_ref(),
                        window,
                        cx,
                    );
                })
                .unwrap();
            harness.wait_for_save(&mut vcx);

            // Unavailable roster read (error set, swarms_read false) keeps the tab.
            harness.agents.as_ref().unwrap().update(Snapshot {
                error: Some("offline"),
                swarms_read: false,
                swarms: Vec::new(),
                ..Snapshot::default()
            });
            let changed = harness
                .window
                .update(&mut vcx, |browser, _, cx| {
                    browser.close_finished_swarm_tabs(cx)
                })
                .unwrap();
            assert!(!changed);
            assert!(
                harness
                    .reload_model()
                    .workspace()
                    .unwrap()
                    .tabs
                    .iter()
                    .any(|tab| tab.name == "sw-unavail")
            );
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn close_finished_swarm_tabs_defers_while_inline_editing_is_active(
            cx: &mut TestAppContext,
        ) {
            let running = Snapshot {
                swarms_read: true,
                swarms: vec![Swarm {
                    name: "sw-edit".into(),
                    initiator: "lead".into(),
                    members: vec!["coder".into()],
                    integration: None,
                }],
                ..Snapshot::default()
            };
            let (harness, mut vcx) = BrowserHarness::start(Some("lc-sw-edit"), true, running, cx);

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let target = browser.creation_target();
                    browser.open_swarm_tab(
                        ("lead", "sw-edit", &["coder".into()]),
                        target.as_ref(),
                        window,
                        cx,
                    );
                })
                .unwrap();
            harness.wait_for_save(&mut vcx);

            // Full empty read while inline name editing is active defers closing
            // without starting or queueing a save.
            harness.agents.as_ref().unwrap().update(Snapshot {
                swarms_read: true,
                swarms: Vec::new(),
                ..Snapshot::default()
            });
            let changed = harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let target = browser
                        .layout
                        .as_ref()
                        .unwrap()
                        .model()
                        .edit_workspace_name()
                        .unwrap();
                    browser.edit_name(Some(target), false, window, cx);
                    let changed = browser.close_finished_swarm_tabs(cx);
                    assert!(!browser.saving);
                    assert!(browser.pending_save.is_none());
                    changed
                })
                .unwrap();
            assert!(!changed);
            assert!(
                harness
                    .reload_model()
                    .workspace()
                    .unwrap()
                    .tabs
                    .iter()
                    .any(|tab| tab.name == "sw-edit")
            );

            // Once editing ends, the next check closes the finished swarm tab.
            vcx.simulate_keystrokes("escape");
            vcx.run_until_parked();
            let closed = harness
                .window
                .update(&mut vcx, |browser, _, cx| {
                    assert!(browser.editing.is_none());
                    browser.close_finished_swarm_tabs(cx)
                })
                .unwrap();
            assert!(closed);
            harness.wait_for_save(&mut vcx);
            assert!(
                !harness
                    .reload_model()
                    .workspace()
                    .unwrap()
                    .tabs
                    .iter()
                    .any(|tab| tab.name == "sw-edit")
            );
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn escape_exits_focus_mode_on_split_tab(cx: &mut TestAppContext) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.create(Create::Split(Direction::Right), window, cx);
                })
                .unwrap();
            harness.wait_for_save(&mut vcx);

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser
                        .layout
                        .as_mut()
                        .unwrap()
                        .model_mut()
                        .set_focus_mode(true);
                    if let Some(focus) = &browser.navigation {
                        window.focus(focus, cx);
                    }
                    cx.notify();
                })
                .unwrap();
            vcx.refresh().unwrap();
            assert!(
                harness
                    .window
                    .read_with(&vcx, |b, _| b.layout.as_ref().unwrap().model().focus_mode())
                    .unwrap()
            );

            vcx.simulate_keystrokes("escape");
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            assert!(
                !harness
                    .window
                    .read_with(&vcx, |b, _| b.layout.as_ref().unwrap().model().focus_mode())
                    .unwrap()
            );
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn close_pane_removes_focused_pane_from_split_tab_and_persists(cx: &mut TestAppContext) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
            let surviving_id = harness.reload_model().pane().unwrap().id.clone();

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.create(Create::Split(Direction::Below), window, cx);
                })
                .unwrap();
            harness.wait_for_save(&mut vcx);
            let after_split = harness.reload_model();
            let closed_id = after_split.pane().unwrap().id.clone();
            assert_ne!(closed_id, surviving_id);
            assert_eq!(after_split.tab().unwrap().tree.leaf_count(), 2);

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.close_pane(window, cx);
                })
                .unwrap();
            harness.wait_for_save(&mut vcx);

            let remaining: Vec<String> = harness
                .reload_model()
                .tab()
                .unwrap()
                .tree
                .leaves()
                .into_iter()
                .map(|leaf| leaf.id.clone())
                .collect();
            assert_eq!(remaining, vec![surviving_id]);
            assert!(!remaining.contains(&closed_id));
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn pinning_tab_persists_and_blocks_close_tab(cx: &mut TestAppContext) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.create(Create::Tab, window, cx);
                })
                .unwrap();
            harness.wait_for_save(&mut vcx);
            assert_eq!(harness.reload_model().workspace().unwrap().tabs.len(), 2);

            let ticket = harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let origin = browser.selected_navigation_origin();
                    let tab_id = browser
                        .layout
                        .as_ref()
                        .unwrap()
                        .model()
                        .tab()
                        .unwrap()
                        .id
                        .clone();
                    browser.open_tab_menu(
                        origin.as_ref(),
                        &tab_id,
                        point(px(80.0), px(120.0)),
                        window,
                        cx,
                    );
                    browser.tab_menu.as_ref().unwrap().ticket.clone()
                })
                .unwrap();
            vcx.refresh().unwrap();

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.tab_action(&ticket, TabAction::Pin(true), window, cx);
                })
                .unwrap();
            harness.wait_for_save(&mut vcx);
            assert!(harness.reload_model().tab().unwrap().pinned);

            // Closing a pinned tab is ignored without saving.
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.close_tab(window, cx);
                    assert!(!browser.saving);
                })
                .unwrap();
            assert_eq!(harness.reload_model().workspace().unwrap().tabs.len(), 2);
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn window_shown_hides_and_reveals_empty_pane_choosers(cx: &mut TestAppContext) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
            let chooser = harness
                .window
                .read_with(&vcx, |b, _| {
                    b.new_panes
                        .values()
                        .next()
                        .expect("empty pane mounts a chooser")
                        .0
                        .clone()
                })
                .unwrap();
            assert!(chooser.read_with(&vcx, |c, _| c.is_visible()));

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.window_shown(gpui::WindowVisibility::Hidden, window, cx);
                })
                .unwrap();
            assert!(!chooser.read_with(&vcx, |c, _| c.is_visible()));

            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.window_shown(gpui::WindowVisibility::Visible, window, cx);
                })
                .unwrap();
            vcx.refresh().unwrap();
            assert!(chooser.read_with(&vcx, |c, _| c.is_visible()));
            harness.close(&mut vcx);
        }

        /// Under New profile's screens, the workspace they hide keeps its
        /// panes, and its pages are not drawn over them.
        #[gpui::test]
        fn new_profile_leaves_the_panes_it_hides_alone(cx: &mut TestAppContext) {
            let (harness, mut vcx) =
                BrowserHarness::start(Some("lc-flow"), true, Snapshot::default(), cx);
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let pane = browser.layout.as_ref().unwrap().model().pane().unwrap();
                    let (pane, view) = (pane.id.clone(), View::of(ViewKind::Connections));
                    assert!(browser.open_view(&pane, view, window, cx));
                })
                .unwrap();
            harness.wait_for_save(&mut vcx);
            let shown = |browser: &Browser, cx: &gpui::App| {
                let (view, _) = browser.views.values().next().unwrap();
                view.read(cx).visibility().get()
            };
            harness.wait_until(&mut vcx, |browser| !browser.views.is_empty());
            vcx.refresh().unwrap();
            assert!(harness.window.read_with(&vcx, shown).unwrap());

            let client = crate::profiles::Client::for_test(
                "/usr/bin/false".into(),
                harness.dir.path().to_owned(),
                Vec::new(),
            );
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.profile_client = Some(Ok(client));
                    browser.open_profile_flow(String::new(), window, cx);
                    assert!(browser.profile_flow_here(cx));
                })
                .unwrap();
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            assert!(!harness.window.read_with(&vcx, shown).unwrap());
            let before = harness.reload_model();
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.close_pane(window, cx);
                    browser.close_tab(window, cx);
                    browser.detach_focused(window, cx);
                    assert!(!browser.saving && !browser.close_pending);
                    assert_eq!(browser.layout.as_ref().unwrap().model(), &before);
                })
                .unwrap();
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn inline_workspace_rename_commits_new_name_to_store(cx: &mut TestAppContext) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let target = browser
                        .layout
                        .as_ref()
                        .unwrap()
                        .model()
                        .edit_workspace_name()
                        .unwrap();
                    browser.edit_name(Some(target), false, window, cx);
                })
                .unwrap();
            vcx.run_until_parked();
            vcx.refresh().unwrap();

            vcx.simulate_keystrokes(select_all_chord());
            vcx.simulate_input("Backend");
            vcx.simulate_keystrokes("enter");
            harness.wait_for_save(&mut vcx);

            assert!(
                harness
                    .window
                    .read_with(&vcx, |browser, _| browser.editing.is_none())
                    .unwrap()
            );
            let saved = harness.reload_model();
            assert_eq!(saved.workspace().unwrap().name, "Backend");
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn inline_rename_waits_for_a_save_already_running(cx: &mut TestAppContext) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
            let original = harness.reload_model().workspace().unwrap().name.clone();
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let target = browser
                        .layout
                        .as_ref()
                        .unwrap()
                        .model()
                        .edit_workspace_name()
                        .unwrap();
                    browser.edit_name(Some(target), false, window, cx);
                })
                .unwrap();
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            vcx.simulate_keystrokes(select_all_chord());
            vcx.simulate_input("Backend");

            // A save runs, as one of a switched feed: what it lands would
            // replace a rename made now, so Enter leaves the name open.
            let set_saving = |saving, vcx: &mut gpui::VisualTestContext| {
                harness
                    .window
                    .update(vcx, |browser, _, _| browser.saving = saving)
                    .unwrap();
            };
            set_saving(true, &mut vcx);
            vcx.simulate_keystrokes("enter");
            vcx.run_until_parked();
            harness
                .window
                .read_with(&vcx, |browser, _| {
                    assert!(browser.editing.is_some());
                    let model = browser.layout.as_ref().unwrap().model();
                    assert_eq!(model.workspace().unwrap().name, original);
                })
                .unwrap();

            // Settled, Enter saves the name.
            set_saving(false, &mut vcx);
            vcx.simulate_keystrokes("enter");
            harness.wait_for_save(&mut vcx);
            assert_eq!(harness.reload_model().workspace().unwrap().name, "Backend");
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn inline_rename_outlives_a_change_made_elsewhere(cx: &mut TestAppContext) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    browser.begin_name(false, window, cx)
                })
                .unwrap();
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            vcx.simulate_keystrokes(select_all_chord());
            vcx.simulate_input("Back");
            // What another window's change to the tab shown asks for.
            harness
                .window
                .update(&mut vcx, |browser, _, cx| {
                    browser.reset_focus = true;
                    cx.notify();
                })
                .unwrap();
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            vcx.simulate_input("end");
            vcx.simulate_keystrokes("enter");
            harness.wait_for_save(&mut vcx);
            assert_eq!(harness.reload_model().workspace().unwrap().name, "Backend");
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn inline_rename_keeps_editor_open_on_empty_input(cx: &mut TestAppContext) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
            let original = harness.reload_model().workspace().unwrap().name.clone();
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let target = browser
                        .layout
                        .as_ref()
                        .unwrap()
                        .model()
                        .edit_workspace_name()
                        .unwrap();
                    browser.edit_name(Some(target), false, window, cx);
                })
                .unwrap();
            vcx.run_until_parked();
            vcx.refresh().unwrap();

            vcx.simulate_keystrokes(select_all_chord());
            vcx.simulate_keystrokes("backspace");
            vcx.simulate_keystrokes("enter");
            vcx.run_until_parked();

            harness
                .window
                .read_with(&vcx, |browser, _| {
                    assert!(browser.editing.is_some());
                    assert!(!browser.saving);
                })
                .unwrap();
            assert_eq!(harness.reload_model().workspace().unwrap().name, original);
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn inline_rename_escape_cancels_without_saving(cx: &mut TestAppContext) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
            let original = harness.reload_model().workspace().unwrap().name.clone();
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let target = browser
                        .layout
                        .as_ref()
                        .unwrap()
                        .model()
                        .edit_workspace_name()
                        .unwrap();
                    browser.edit_name(Some(target), false, window, cx);
                })
                .unwrap();
            vcx.run_until_parked();
            vcx.refresh().unwrap();

            vcx.simulate_keystrokes(select_all_chord());
            vcx.simulate_input("Unsaved");
            vcx.simulate_keystrokes("escape");
            vcx.run_until_parked();

            harness
                .window
                .read_with(&vcx, |browser, _| {
                    assert!(browser.editing.is_none());
                    assert!(!browser.saving);
                })
                .unwrap();
            assert_eq!(harness.reload_model().workspace().unwrap().name, original);
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn inline_rename_cancels_with_notice_on_peer_conflict(cx: &mut TestAppContext) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
            harness
                .window
                .update(&mut vcx, |browser, window, cx| {
                    let target = browser
                        .layout
                        .as_ref()
                        .unwrap()
                        .model()
                        .edit_workspace_name()
                        .unwrap();
                    browser.edit_name(Some(target), false, window, cx);
                })
                .unwrap();
            vcx.run_until_parked();
            vcx.refresh().unwrap();

            // A peer saves a competing rename directly in the shared Store while
            // the inline editor is open.
            let mut peer_store = Store::open_existing_writable(harness.dir.path()).unwrap();
            let mut peer_base = peer_store.load().unwrap();
            let mut peer_model = peer_base.model().clone();
            let peer_edit = peer_model.edit_workspace_name().unwrap();
            assert_eq!(
                peer_edit.apply(&mut peer_model, "Peer Name"),
                agent_interface_model::RenameOutcome::Applied
            );
            assert!(
                !peer_store
                    .save(&mut peer_base, &peer_model)
                    .unwrap()
                    .conflict
            );

            vcx.simulate_keystrokes(select_all_chord());
            vcx.simulate_input("Local Name");
            vcx.simulate_keystrokes("enter");
            harness.wait_for_save(&mut vcx);

            harness
                .window
                .read_with(&vcx, |browser, _| {
                    assert!(browser.editing.is_none());
                    assert!(
                        browser
                            .save_notice
                            .as_deref()
                            .is_some_and(|m| m.contains("The library changed"))
                    );
                })
                .unwrap();
            assert_eq!(
                harness.reload_model().workspace().unwrap().name,
                "Peer Name"
            );
            harness.close(&mut vcx);
        }

        #[gpui::test]
        fn cross_tab_pane_drag_returns_to_origin_tab_on_concurrent_save_conflict(
            cx: &mut TestAppContext,
        ) {
            let (harness, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
            vcx.simulate_resize(gpui::size(px(1200.0), px(760.0)));

            // Build Tab A with P1 and P2, and Tab B with P3; start on Tab A.
            let (tab_a_id, tab_b_id, p2_id) = {
                let mut store = Store::open_existing_writable(harness.dir.path()).unwrap();
                let mut base = store.load().unwrap();
                let mut model = base.model().clone();
                let tab_a_id = model.tab().unwrap().id.clone();
                model.split(Direction::Right, "/work".into(), true);
                let p2_id = model.pane().unwrap().id.clone();
                model.add_tab(Some("Second".into()), "/work".into(), true);
                let tab_b_id = model.tab().unwrap().id.clone();
                assert!(model.choose_tab(&tab_a_id));
                assert!(!store.save(&mut base, &model).unwrap().conflict);
                (tab_a_id, tab_b_id, p2_id)
            };

            let reload = Store::open_existing_writable(harness.dir.path())
                .unwrap()
                .load()
                .unwrap();
            harness
                .window
                .update(&mut vcx, |browser, _, cx| {
                    browser.layout = Some(WindowLayout::new(reload));
                    cx.notify();
                })
                .unwrap();
            vcx.refresh().unwrap();

            // Begin dragging P2 from Tab A into Tab B so the UI previews Tab B.
            let drop_pos = harness
                .window
                .update(&mut vcx, |browser, _, cx| {
                    let origin = browser.selected_navigation_origin();
                    let p2_bounds = *browser
                        .pane_bounds
                        .borrow()
                        .get(&p2_id)
                        .expect("P2 bounds measured");
                    let start = p2_bounds.center();
                    browser.begin_pane_drag(origin.as_ref(), &p2_id, start);
                    let area = browser
                        .pane_motion
                        .as_ref()
                        .and_then(crate::desktop::pane_motion::Motion::area);
                    let drag = browser.pane_drag.as_mut().expect("drag started");
                    assert!(drag.motion(point(start.x + px(20.0), start.y), area));
                    let layout = browser.layout.as_mut().unwrap();
                    assert!(drag.enter(layout.model(), &tab_b_id));
                    layout.navigate_mut(|m| m.choose_tab(&tab_b_id));
                    cx.notify();
                    point(start.x + px(20.0), start.y)
                })
                .unwrap();
            vcx.refresh().unwrap();

            // Concurrent peer edit on Tab B forces a Store save conflict on drop.
            let mut peer_store = Store::open_existing_writable(harness.dir.path()).unwrap();
            let mut peer_base = peer_store.load().unwrap();
            let mut peer_model = peer_base.model().clone();
            assert!(peer_model.choose_tab(&tab_b_id));
            peer_model.split(Direction::Below, "/work".into(), true);
            assert!(
                !peer_store
                    .save(&mut peer_base, &peer_model)
                    .unwrap()
                    .conflict
            );

            vcx.simulate_mouse_up(drop_pos, gpui::MouseButton::Left, gpui::Modifiers::none());
            harness.wait_for_save(&mut vcx);
            vcx.refresh().unwrap();

            let (active_tab, notice) = harness
                .window
                .read_with(&vcx, |browser, _| {
                    (
                        browser
                            .layout
                            .as_ref()
                            .unwrap()
                            .model()
                            .tab()
                            .unwrap()
                            .id
                            .clone(),
                        browser.save_notice.clone(),
                    )
                })
                .unwrap();
            harness.close(&mut vcx);

            assert!(
                notice
                    .as_deref()
                    .is_some_and(|m| m.contains("The library changed")),
                "expected conflict notice, got: {notice:?}"
            );
            assert_eq!(
                active_tab, tab_a_id,
                "cross-tab pane drag must return to origin tab A after concurrent save conflict \
                 (stuck on {active_tab})"
            );
        }
    }
}
