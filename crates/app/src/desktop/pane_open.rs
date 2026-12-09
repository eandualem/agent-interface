//! Opening terminals, views, and attachments; resize drags; the inline name
//! editor; library picking; agent-restart following; and setup-agent layout
//! placement.

use agent_interface_core::{Attachment, Direction, Layout, Leaf, View};
use agent_interface_store::Document;
use gpui::{AnyElement, Context, PathPromptOptions, Window, div, prelude::*};

use super::{
    Attaching, AttachmentEdit, Beside, Browser, Choice, Owed, Selection, SessionChooser, Target,
    agent_status, navigation_origin, settings, split_resize, views, workspace, workspace_profiles,
};
use crate::library::{Library, WindowLayout};

impl Browser {
    /// Open a terminal from an empty pane's chooser, only if the pane is
    /// still empty once shared changes are applied.
    pub(super) fn open_terminal_in_empty(
        &mut self,
        pane: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = self.pane_navigation_origin(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.pane_origin_is_current(pane, origin.as_ref()) {
            self.save_notice = Some("The pane's workspace changed. Choose again.".into());
            cx.notify();
            return;
        }
        let empty = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().tab())
            .is_some_and(|tab| {
                tab.tree
                    .leaves()
                    .iter()
                    .any(|leaf| leaf.id == pane && leaf.empty)
            });
        if empty {
            self.open_terminal(pane, None, window, cx);
        } else {
            self.save_notice = Some("The pane changed. Choose again.".into());
            cx.notify();
        }
    }

    pub(super) fn open_terminal(
        &mut self,
        pane: &str,
        expected: Option<&Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        // Bound shells use the provider's environment, never this captured one.
        if let Some(Err(error)) = &self.shell_environment
            && matches!(self.pane_connection(pane), Ok(None))
        {
            self.save_notice = Some(format!("Cannot open terminal: {error}"));
            cx.notify();
            return;
        }
        let origin = self.pane_navigation_origin(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.pane_origin_is_current(pane, origin.as_ref()) {
            self.save_notice = Some("The pane's workspace changed. Choose again.".into());
            cx.notify();
            return;
        }
        if self.pane_connection(pane).is_err() {
            self.save_notice = Some("The workspace profile is unavailable.".into());
            cx.notify();
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        if expected.is_some_and(|target| {
            !layout.model().tab().is_some_and(|tab| {
                tab.tree
                    .leaves()
                    .iter()
                    .any(|leaf| target.matches_leaf(leaf))
            })
        }) {
            return;
        }
        if !layout
            .model()
            .tab()
            .is_some_and(|tab| !layout.model().focus_mode() || tab.focus == pane)
            || !layout.model_mut().choose_pane(pane)
        {
            return;
        }
        let Some(target) = AttachmentEdit::capture(layout.model()) else {
            return;
        };
        let Some(proposal) = target.propose_shell(layout) else {
            self.save_notice = Some("The pane changed. Choose Open terminal again.".into());
            cx.notify();
            return;
        };
        self.shell_after_save = proposal.1.pane().cloned();
        self.terminal_to_focus = proposal.1.pane().map(|leaf| leaf.id.clone());
        self.pending_save = Some(proposal);
        self.editing = None;
        self.chooser = None;
        self.tab_menu = None;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
    }

    /// Show a view in an empty pane. Like opening a terminal, the pane changes
    /// only once the library has saved it.
    /// Returns whether the save started.
    pub(super) fn open_view(
        &mut self,
        pane: &str,
        view: View,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.saving || self.save_failed {
            return false;
        }
        let owner = self.pane_owner(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if owner.is_none() || owner != self.pane_owner(pane) {
            return false;
        }
        let Some(layout) = &mut self.layout else {
            return false;
        };
        if !layout
            .model()
            .tab()
            .is_some_and(|tab| !layout.model().focus_mode() || tab.focus == pane)
            || !layout.model_mut().choose_pane(pane)
        {
            return false;
        }
        let Some(target) = AttachmentEdit::capture(layout.model()) else {
            return false;
        };
        let (base, mut proposed) = layout.save_snapshot();
        if !target.displayed(&proposed) || !proposed.show_view(&target.tab, &target.pane, view) {
            self.save_notice = Some("The pane changed. Choose the view again.".into());
            cx.notify();
            return false;
        }
        let _ = layout.model_mut().retain_navigation(&proposed);
        self.pending_save = Some((base, proposed));
        self.editing = None;
        self.chooser = None;
        self.tab_menu = None;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
        true
    }

    /// Show the workspace pane in the empty pane `pane`, opening on
    /// `opening` once its view appears.
    pub(super) fn open_workspace_on(
        &mut self,
        pane: &str,
        opening: views::Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace_for_pane(pane))
            .map(|space| space.id.clone())
        else {
            return;
        };
        let Some(owner) = self.pane_owner(pane) else {
            return;
        };
        if self.open_view(
            pane,
            View::of(agent_interface_core::ViewKind::Reports),
            window,
            cx,
        ) {
            self.openings.insert(
                pane.to_owned(),
                Owed {
                    workspace,
                    owner,
                    opening,
                },
            );
            self.section_saving = Some(pane.to_owned());
        }
    }

    /// Split `pane` and show `content` in the new pane to its right, saved
    /// like any split before it appears.
    pub(super) fn open_beside(
        &mut self,
        pane: &str,
        content: Beside,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        let owner = self.pane_owner(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if owner.is_none() || owner != self.pane_owner(pane) {
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        if !layout.model_mut().choose_pane(pane) {
            return;
        }
        let (base, mut proposed) = layout.save_snapshot();
        let cwd = if proposed
            .workspace()
            .is_some_and(|space| space.profile_id.is_some())
        {
            "/".into()
        } else {
            proposed
                .pane()
                .and_then(|leaf| leaf.cwd.clone())
                .or_else(|| std::env::var("HOME").ok())
                .unwrap_or_else(|| "/".into())
        };
        if !proposed.choose_pane(pane) || !proposed.split(Direction::Right, cwd, true) {
            return;
        }
        let (Some(tab), Some(added)) = (
            proposed.tab().map(|tab| tab.id.clone()),
            proposed.pane().map(|leaf| leaf.id.clone()),
        ) else {
            return;
        };
        let mut owed = None;
        let shown = match content {
            Beside::View(view) => proposed.show_view(&tab, &added, view),
            Beside::Session(attachment) => proposed.attach(Some(attachment)),
            Beside::Opening(opening) => {
                let (Some(workspace), Some(owner)) =
                    (proposed.workspace().map(|space| space.id.clone()), owner)
                else {
                    return;
                };
                owed = Some(Owed {
                    workspace,
                    owner,
                    opening,
                });
                proposed.show_view(
                    &tab,
                    &added,
                    View::of(agent_interface_core::ViewKind::Reports),
                )
            }
        };
        if !shown {
            return;
        }
        // The new pane is not in the displayed tree yet; select it once saved.
        self.creation_from = Some(Selection::capture(layout.model()));
        self.pending_save = Some((base, proposed));
        // Owed until the split's save decides it, as an empty pane's opening.
        if let Some(owed) = owed {
            self.openings.insert(added.clone(), owed);
            self.section_saving = Some(added);
        }
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        self.save(cx);
    }

    /// Attach a session chosen in an empty pane's chooser, saved like any
    /// attachment before the pane changes.
    pub(super) fn attach_into(
        &mut self,
        pane: &str,
        name: &str,
        remote: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.saving || self.save_failed {
            return false;
        }
        let owner = self.pane_owner(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if owner.is_none() || owner != self.pane_owner(pane) {
            return false;
        }
        let source = match (remote.as_deref(), self.pane_connection(pane)) {
            (Some(profile), Ok(Some(connection)))
                if connection.identity().profile_id == profile =>
            {
                None
            }
            (None, Ok(connection)) => {
                let socket = match connection {
                    Some(c) => c.tmux_socket().to_str().map(str::to_owned),
                    None => self
                        .source
                        .as_ref()
                        .and_then(|s| s.as_ref().ok())
                        .and_then(|p| p.to_str())
                        .map(str::to_owned),
                };
                let Some(socket) = socket else {
                    self.save_notice = Some("The workspace session source is unavailable.".into());
                    cx.notify();
                    return false;
                };
                Some(socket)
            }
            _ => return false,
        };
        let Some(layout) = &mut self.layout else {
            return false;
        };
        if !layout
            .model()
            .tab()
            .is_some_and(|tab| !layout.model().focus_mode() || tab.focus == pane)
            || !layout.model_mut().choose_pane(pane)
        {
            return false;
        }
        let Some(destination) = AttachmentEdit::capture(layout.model()) else {
            return false;
        };
        // Another window may have filled the pane since the chooser drew it.
        if !destination.empty {
            self.save_notice = Some("The pane changed. Choose again.".into());
            cx.notify();
            return false;
        }
        let attachment = Attachment {
            remote_profile: remote,
            session: name.into(),
            source_socket: source,
        };
        let taken = if let Some(proposal) = destination.propose(layout, attachment) {
            self.pending_save = Some(proposal);
            self.save(cx);
            true
        } else {
            self.save_notice = Some("The pane changed. Choose the session again.".into());
            false
        };
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
        taken
    }

    /// Open a session setup points at, such as the agent first-run setup added, in
    /// a workspace bound to that setup's profile. On first run, a fresh window's
    /// untouched workspace takes the binding; reconcile then verifies the connection,
    /// and the pane attaches once it is. `label` names a workspace this creates.
    pub(super) fn open_setup_agent(
        &mut self,
        name: &str,
        profile_id: &str,
        label: &str,
        first_run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.saving || self.save_failed {
            return false;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Some(layout) = &self.layout else {
            return false;
        };
        let Some((base, proposed)) = setup_agent_layout(layout, name, profile_id, label, first_run)
        else {
            // Already shown: go to it.
            let shown = layout
                .model()
                .workspaces
                .iter()
                .filter(|space| space.profile_id.as_deref() == Some(profile_id))
                .find_map(|space| {
                    space.tabs.iter().find_map(|tab| {
                        tab.tree
                            .leaves()
                            .into_iter()
                            .find(|leaf| {
                                leaf.attachment
                                    .as_ref()
                                    .is_some_and(|attachment| attachment.session == name)
                            })
                            .map(|leaf| (space.id.clone(), tab.id.clone(), leaf.id.clone()))
                    })
                });
            // Not shown either: the layout could not be made, so say it failed.
            let Some((space, tab, pane)) = shown else {
                return false;
            };
            if let Some(layout) = self.layout.as_mut() {
                let model = layout.model_mut();
                if model.choose_workspace(&space) && model.choose_tab(&tab) {
                    model.choose_pane(&pane);
                    match self.terminals.get(&pane) {
                        Some(terminal) => {
                            terminal.update(cx, |terminal, cx| terminal.focus_terminal(window, cx))
                        }
                        None => self.terminal_to_focus = Some(pane),
                    }
                }
                cx.notify();
            }
            window.activate_window();
            return true;
        };
        self.creation_from = Some(Selection::capture(layout.model()));
        self.terminal_to_focus = proposed.pane().map(|leaf| leaf.id.clone());
        self.pending_save = Some((base, proposed));
        self.save(cx);
        window.activate_window();
        true
    }

    pub(super) fn open_attach(&mut self, pane: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        let origin = self.pane_navigation_origin(pane);
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.pane_origin_is_current(pane, origin.as_ref()) {
            self.save_notice = Some("The pane's workspace changed. Choose again.".into());
            cx.notify();
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        if !layout
            .model()
            .tab()
            .is_some_and(|tab| !layout.model().focus_mode() || tab.focus == pane)
            || !layout.model_mut().choose_pane(pane)
        {
            return;
        }
        let Some(destination) = AttachmentEdit::capture(layout.model()) else {
            return;
        };
        let Ok(connection) = self.pane_connection(pane) else {
            self.save_notice = Some("The workspace profile is unavailable.".into());
            cx.notify();
            return;
        };
        let source = match &connection {
            Some(connection) => Some(connection.tmux_socket().to_owned()),
            None => self
                .source
                .as_ref()
                .and_then(|source| source.as_ref().ok())
                .cloned(),
        };
        let Some(source) = source else {
            self.error = Some("Source socket unavailable".into());
            cx.notify();
            return;
        };
        let Some(saved_source) = source.to_str().map(str::to_owned) else {
            self.error = Some("The source socket path cannot be saved as text.".into());
            cx.notify();
            return;
        };
        self.editing = None;
        self.tab_menu = None;
        self.chooser = None;
        self.reset_focus = false;
        let view = cx.new(|cx| match &connection {
            Some(connection) => SessionChooser::new_bound(connection.clone(), window, cx),
            None => SessionChooser::new(source, window, cx),
        });
        let events = cx.subscribe_in(&view, window, |browser, chooser, event, window, cx| {
            if !browser
                .chooser
                .as_ref()
                .is_some_and(|active| active.view == *chooser)
            {
                return;
            }
            match event {
                Choice::Cancel => {
                    if chooser.read(cx).focused(window, cx)
                        && let Some(focus) = &browser.navigation
                    {
                        window.focus(focus, cx);
                    }
                    browser.chooser = None;
                }
                Choice::Session(name) => browser.attach_session(name, window, cx),
            }
            cx.notify();
        });
        self.chooser = Some(Attaching {
            connection,
            destination,
            source: saved_source,
            view,
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn attach_session(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chooser) = self.chooser.take() else {
            return;
        };
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        let Ok(current) = self.pane_connection(&chooser.destination.pane) else {
            return;
        };
        if current.as_ref().map(|c| c.connection_key())
            != chooser.connection.as_ref().map(|c| c.connection_key())
        {
            self.save_notice =
                Some("The workspace connection changed. Choose the session again.".into());
            cx.notify();
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        let attachment = Attachment {
            remote_profile: None,
            session: name.into(),
            source_socket: Some(chooser.source),
        };
        if let Some(proposal) = chooser.destination.propose(layout, attachment) {
            // The displayed model retains its original terminal until saving
            // completes. Failed or conflicting edits never start a replacement.
            self.pending_save = Some(proposal);
            self.save(cx);
        } else {
            self.save_notice =
                Some("The destination changed. Open Attach session again to retry.".into());
        }
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    pub(super) fn name_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let field = self
            .editing
            .as_ref()
            .expect("active name editor")
            .field
            .clone();
        // Enter saves and Escape or clicking elsewhere cancels; the row under
        // the heading says so, as in the source's inline editor.
        div()
            .min_w_0()
            .w_full()
            .on_mouse_down_out(cx.listener(|browser, _, _, cx| {
                browser.editing = None;
                cx.notify();
            }))
            .child(field)
            .into_any_element()
    }

    pub(super) fn pick_library(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.save_failed {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open library".into()),
        });
        cx.spawn(async move |this, cx| match paths.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update(cx, |browser, cx| browser.open(Some(path), cx));
                }
            }
            Ok(Err(error)) => {
                let _ = this.update(cx, |browser, cx| {
                    browser.error = Some(error.to_string());
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }

    pub(super) fn begin_resize(
        &mut self,
        origin: Option<&navigation_origin::Origin>,
        split: &str,
        position: gpui::Point<gpui::Pixels>,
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
            return;
        }
        self.pane_drag = None;
        self.resize = self.layout.as_ref().and_then(|layout| {
            let bounds = *self.split_bounds.borrow().get(split)?;
            split_resize::Drag::begin(layout.model(), split, bounds, position).map(|mut drag| {
                drag.origin = origin.cloned();
                drag
            })
        });
        if self.resize.is_some() {
            self.editing = None;
            self.chooser = None;
            self.tab_menu = None;
            self.workspace_menu = false;
            if let Some(focus) = &self.navigation {
                window.focus(focus, cx);
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Keep a dragged panel width: save it and repaint every window.
    pub(super) fn finish_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        let saved_width = self.sidebar_drag.take().and_then(|drag| drag.2);
        if saved_width == settings::sidebar_width() {
            // Nothing to save, but a drag back to where it began still
            // ends: draw what the drag held back.
            cx.refresh_windows();
            return;
        }
        let (done, saved) = futures::channel::oneshot::channel();
        settings::save_in_background(settings::Settings::current(), move |result| {
            let _ = done.send(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(error)) = saved.await {
                let _ = this.update(cx, |browser, cx| {
                    browser.save_notice = Some(format!("Panel width not saved: {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
        cx.refresh_windows();
    }

    pub(super) fn resize_motion(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pane_drag.as_ref().is_some_and(|drag| drag.dragging) {
            self.pane_drag_motion(event, window, cx);
            return;
        }
        if let Some((start, width, _)) = self.sidebar_drag {
            if event.dragging() {
                let width = f32::from(width + event.position.x - start).round();
                settings::set_sidebar_width(width.max(0.0) as u32);
            } else {
                self.finish_sidebar_drag(cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self
            .resize
            .as_ref()
            .is_some_and(|drag| !self.selected_origin_is_current(drag.origin.as_ref()))
        {
            self.resize = None;
            cx.notify();
            return;
        }
        let Some(drag) = &mut self.resize else {
            return;
        };
        if !drag.dragging {
            return;
        }
        if event.dragging()
            && self
                .layout
                .as_ref()
                .is_some_and(|layout| drag.valid(layout.model()))
            && self.split_bounds.borrow().get(&drag.split) == Some(&drag.bounds)
        {
            drag.motion(event.position);
        } else {
            self.resize = None;
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn finish_resize(
        &mut self,
        event: &gpui::MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != gpui::MouseButton::Left {
            return;
        }
        if self.pane_drag.as_ref().is_some_and(|drag| drag.dragging) {
            // Pane dragging ends after button presses have cleared in capture.
            return;
        }
        if self.sidebar_drag.is_some() {
            self.finish_sidebar_drag(cx);
            return;
        }
        if self
            .resize
            .as_ref()
            .is_some_and(|drag| !self.selected_origin_is_current(drag.origin.as_ref()))
        {
            self.resize = None;
            cx.notify();
            return;
        }
        let Some(drag) = &mut self.resize else {
            return;
        };
        if !drag.dragging {
            return;
        }
        drag.dragging = false;
        drag.motion(event.position);
        let proposal = self.layout.as_ref().and_then(|layout| {
            (self.split_bounds.borrow().get(&drag.split) == Some(&drag.bounds))
                .then(|| drag.proposal(layout))
                .flatten()
        });
        if let Some(proposal) = proposal {
            self.pending_save = Some(proposal);
            self.save(cx);
        } else {
            self.resize = None;
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Browser {
    /// Tell each terminal of its agent's restart from the roster, as a
    /// render does: a roster read that changed nothing still says when it
    /// was read, which a restart under way waits on. A terminal redraws
    /// only when its restart moves on.
    pub(super) fn follow_restarts(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else {
            return;
        };
        // Each workspace's connection and roster once, not once per pane.
        for space in &layout.model().workspaces {
            let workspace_profiles::Route::Bound(connection) = self.workspace_profiles.route(space)
            else {
                continue;
            };
            let Some(agents) = self.workspace_agents(space) else {
                continue;
            };
            let current = connection.connection_key();
            for leaf in space.tabs.iter().flat_map(|tab| tab.tree.leaves()) {
                let Some(terminal) = self.terminals.get(&leaf.id) else {
                    continue;
                };
                // Only while it still holds the connection that roster is from.
                let held = terminal
                    .read(cx)
                    .target
                    .connection
                    .as_ref()
                    .map(|connection| connection.connection_key());
                if held.as_ref() != Some(&current) {
                    continue;
                }
                if let Some(status) = attached_agent(leaf, connection, agents) {
                    terminal.update(cx, |terminal, cx| terminal.set_restart(Some(status), cx));
                }
            }
        }
    }
}

/// A pane's attached agent for a workspace bound to `connection`,
/// whose roster is `agents`.
pub(super) fn attached_agent(
    leaf: &Leaf,
    connection: &agent_interface_roster::profiles::Connection,
    agents: &agent_status::LiveAgents,
) -> Option<(String, agent_status::LiveAgents)> {
    let attachment = leaf.attachment.as_ref()?;
    if attachment
        .remote_profile
        .as_deref()
        .is_some_and(|profile| profile != connection.identity().profile_id)
        || attachment.remote_profile.is_none()
            && attachment
                .source_socket
                .as_deref()
                .is_some_and(|path| std::path::Path::new(path) != connection.tmux_socket())
    {
        return None;
    }
    Some((attachment.session.clone(), agents.clone()))
}

/// The saved change that shows `name` in `profile_id`'s workspace, or `None` when
/// that workspace already shows it. Only first run takes over an untouched window.
pub(super) fn setup_agent_layout(
    layout: &WindowLayout,
    name: &str,
    profile_id: &str,
    label: &str,
    first_run: bool,
) -> Option<(Document, Layout)> {
    let bound =
        |space: &agent_interface_core::Workspace| space.profile_id.as_deref() == Some(profile_id);
    let shows_agent = layout
        .model()
        .workspaces
        .iter()
        .filter(|space| bound(space))
        .any(|space| {
            space
                .tabs
                .iter()
                .flat_map(|tab| tab.tree.leaves())
                .any(|leaf| {
                    leaf.attachment
                        .as_ref()
                        .is_some_and(|attachment| attachment.session == name)
                })
        });
    if shows_agent {
        return None;
    }
    let existing = layout
        .model()
        .workspaces
        .iter()
        .find(|space| bound(space))
        .map(|space| space.id.clone());
    let untouched = first_run
        && layout.model().workspaces.len() == 1
        && layout.model().workspaces[0].profile_id.is_none()
        && layout.model().workspaces[0]
            .tabs
            .iter()
            .flat_map(|tab| tab.tree.leaves())
            .all(|leaf| leaf.empty);
    let (base, mut proposed) = if existing.is_some() || untouched {
        layout.save_snapshot()
    } else {
        workspace::create_profile(layout, label)?
    };
    if let Some(id) = &existing {
        proposed.choose_workspace(id);
    } else {
        let selected = proposed.selected.clone();
        let space = proposed
            .workspaces
            .iter_mut()
            .find(|space| space.id == selected)?;
        space.profile_id = Some(profile_id.to_owned());
    }
    let added = proposed.add_tab(Some(name.into()), "/".into(), true)
        && proposed.attach(Some(Attachment {
            remote_profile: None,
            session: name.into(),
            source_socket: None,
        }));
    added.then_some((base, proposed))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use agent_interface_core::{Direction, View, ViewKind};
    use agent_interface_roster::Snapshot;
    use agent_interface_store::Store;
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::desktop::tests::{FakeBackbone, FakeReply};

    struct BrowserHarness {
        dir: tempfile::TempDir,
        server: Option<FakeBackbone>,
        window: gpui::WindowHandle<Browser>,
    }

    impl BrowserHarness {
        fn start(
            bound_label: Option<&str>,
            empty_pane: bool,
            cx: &mut TestAppContext,
        ) -> (Self, VisualTestContext) {
            // Browser saves on a background executor and starts a Library
            // watcher OS thread on completion; allow parking so cross-thread
            // wakes work cleanly and timers are not spun during teardown.
            cx.executor().allow_parking();
            let dir = tempfile::tempdir().unwrap();
            drop(Store::open_or_create(dir.path()).unwrap());

            let server = bound_label.map(|label| {
                let server = FakeBackbone::start(label);
                server.route(
                    "GET",
                    "/api/agents",
                    FakeReply::ok(serde_json::json!({ "items": [] })),
                );
                server.route(
                    "GET",
                    "/api/policies",
                    FakeReply::ok(serde_json::json!({ "items": [] })),
                );
                server.route(
                    "GET",
                    "/api/documents?limit=100",
                    FakeReply::ok(serde_json::json!({
                        "items": [],
                        "has_more": false,
                        "next_before_id": null,
                    })),
                );
                server.route(
                    "GET",
                    "/api/sheets?limit=50",
                    FakeReply::ok(serde_json::json!({
                        "items": [],
                        "next_cursor": null,
                    })),
                );
                server
            });

            let mut store = Store::open_existing_writable(dir.path()).unwrap();
            let mut base = store.load().unwrap();
            let mut model = base.model().clone();
            model.add_tab(Some("First".into()), "/work".into(), empty_pane);
            if let Some(server) = &server {
                model.workspaces[0].profile_id = Some(server.profile_id().to_owned());
            }
            assert!(!store.save(&mut base, &model).unwrap().conflict);

            let mut browser = Browser {
                layout: Some(WindowLayout::new(store.load().unwrap())),
                directory: Some(dir.path().to_owned()),
                ..Default::default()
            };
            if let Some(server) = &server {
                let conn = server.connection();
                let space = browser.layout.as_ref().unwrap().model().workspaces[0].clone();
                assert!(browser.workspace_profiles.bind(&space, conn.clone()));
                let agents = agent_status::LiveAgents::for_identity(
                    conn.identity().clone(),
                    Snapshot::default(),
                );
                browser
                    .workspace_rosters
                    .insert(space.id.clone(), (conn.connection_key(), agents));
            }

            let window = cx.add_window(move |_, _| browser);
            let mut vcx = VisualTestContext::from_window(window.into(), cx);
            vcx.run_until_parked();
            vcx.refresh().unwrap();

            (
                Self {
                    dir,
                    server,
                    window,
                },
                vcx,
            )
        }

        fn wait_for_save(&self, vcx: &mut VisualTestContext) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                let saving = self
                    .window
                    .read_with(vcx, |browser, _| browser.saving)
                    .unwrap();
                if !saving {
                    break;
                }
                assert!(Instant::now() < deadline, "timed out waiting for save");
                std::thread::yield_now();
            }
            let _ = vcx.refresh();
        }

        fn reload_model(&self) -> Layout {
            let store = Store::open_existing_writable(self.dir.path()).unwrap();
            store.load().unwrap().model().clone()
        }

        fn close(self, vcx: &mut VisualTestContext) {
            let _ = self.window.update(vcx, |browser, window, cx| {
                browser.stop_reader(cx);
                for (chooser, _) in browser.new_panes.values() {
                    chooser.update(cx, |chooser, cx| chooser.set_visible(false, cx));
                }
                browser.new_panes.clear();
                browser.views.clear();
                window.remove_window();
            });
            vcx.run_until_parked();
            drop(self.server);
            drop(self.dir);
        }
    }

    fn select_all_chord() -> &'static str {
        if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        }
    }

    #[gpui::test]
    fn open_terminal_in_empty_saves_shell_into_empty_pane(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, true, cx);
        let pane_id = harness
            .window
            .read_with(&vcx, |browser, _| {
                let leaf = browser.layout.as_ref().unwrap().model().pane().unwrap();
                assert!(leaf.empty);
                leaf.id.clone()
            })
            .unwrap();

        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_terminal_in_empty(&pane_id, window, cx);
                assert!(browser.saving);
            })
            .unwrap();
        harness.wait_for_save(&mut vcx);

        let notice = harness
            .window
            .read_with(&vcx, |browser, _| browser.save_notice.clone())
            .unwrap();
        assert_eq!(notice, None);

        let saved = harness.reload_model();
        let leaf = saved.pane().unwrap();
        assert_eq!(leaf.id, pane_id);
        assert!(!leaf.empty);
        assert!(leaf.runs_terminal());
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn open_terminal_in_empty_refuses_non_empty_pane_with_notice(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, false, cx);
        let pane_id = harness
            .window
            .read_with(&vcx, |browser, _| {
                let leaf = browser.layout.as_ref().unwrap().model().pane().unwrap();
                assert!(!leaf.empty);
                leaf.id.clone()
            })
            .unwrap();

        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_terminal_in_empty(&pane_id, window, cx);
                assert!(!browser.saving);
                assert!(
                    browser
                        .save_notice
                        .as_deref()
                        .is_some_and(|m| m.contains("The pane changed"))
                );
            })
            .unwrap();
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn open_view_saves_view_into_empty_pane(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(Some("po-view"), true, cx);
        let pane_id = harness
            .window
            .read_with(&vcx, |browser, _| {
                browser
                    .layout
                    .as_ref()
                    .unwrap()
                    .model()
                    .pane()
                    .unwrap()
                    .id
                    .clone()
            })
            .unwrap();

        let started = harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_view(&pane_id, View::of(ViewKind::Policies), window, cx)
            })
            .unwrap();
        assert!(started);
        harness.wait_for_save(&mut vcx);

        let saved = harness.reload_model();
        let leaf = saved.pane().unwrap();
        assert_eq!(leaf.id, pane_id);
        assert!(!leaf.empty);
        assert_eq!(leaf.view, Some(View::of(ViewKind::Policies)));
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn open_view_refuses_non_empty_pane_with_notice(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(Some("po-nonempty"), false, cx);
        let pane_id = harness
            .window
            .read_with(&vcx, |browser, _| {
                browser
                    .layout
                    .as_ref()
                    .unwrap()
                    .model()
                    .pane()
                    .unwrap()
                    .id
                    .clone()
            })
            .unwrap();

        let started = harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_view(&pane_id, View::of(ViewKind::Policies), window, cx)
            })
            .unwrap();
        assert!(!started);
        harness
            .window
            .read_with(&vcx, |browser, _| {
                assert!(!browser.saving);
                assert!(
                    browser
                        .save_notice
                        .as_deref()
                        .is_some_and(|m| m.contains("The pane changed"))
                );
            })
            .unwrap();
        assert_eq!(harness.reload_model().pane().unwrap().view, None);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn open_view_refuses_unfocused_pane_while_in_focus_mode(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(Some("po-focus"), true, cx);
        let unfocused_pane = harness
            .window
            .update(&mut vcx, |browser, _, _| {
                let model = browser.layout.as_mut().unwrap().model_mut();
                let first = model.pane().unwrap().id.clone();
                assert!(model.split(Direction::Right, "/".into(), true));
                let second = model.pane().unwrap().id.clone();
                assert!(model.choose_pane(&first));
                model.set_focus_mode(true);
                second
            })
            .unwrap();

        let started = harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_view(&unfocused_pane, View::of(ViewKind::Policies), window, cx)
            })
            .unwrap();
        assert!(!started);
        harness
            .window
            .read_with(&vcx, |browser, _| {
                assert!(!browser.saving);
            })
            .unwrap();
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn inline_workspace_rename_commits_new_name_to_store(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, true, cx);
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
    fn inline_tab_rename_commits_new_name_to_store(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, true, cx);
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                let target = browser
                    .layout
                    .as_ref()
                    .unwrap()
                    .model()
                    .edit_tab_name()
                    .unwrap();
                browser.edit_name(Some(target), true, window, cx);
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.refresh().unwrap();

        vcx.simulate_keystrokes(select_all_chord());
        vcx.simulate_input("Logs");
        vcx.simulate_keystrokes("enter");
        harness.wait_for_save(&mut vcx);

        let saved = harness.reload_model();
        assert_eq!(saved.tab().unwrap().name, "Logs");
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn inline_rename_keeps_editor_open_on_empty_input(cx: &mut TestAppContext) {
        let (harness, mut vcx) = BrowserHarness::start(None, true, cx);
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
        let (harness, mut vcx) = BrowserHarness::start(None, true, cx);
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
        let (harness, mut vcx) = BrowserHarness::start(None, true, cx);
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
        peer_model.rename_workspace("Peer Name");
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
}
