//! Quick views: Decisions, Responses, Notes, Access, Usage, Activity and Team,
//! opened from the status row and lifted over the panes, closed as easily. Each
//! but Notes is the view a pane shows, kept while the workspace's profile
//! stays, so it opens again where it was left; pop out moves it into a pane.
//! Notes is the window's notes pad, kept on this computer, so it opens with
//! or without a profile.

use std::{collections::HashMap, rc::Rc, time::Duration};

use agent_interface_core::{Attachment, View, ViewKind};
use agent_interface_roster::{
    profiles::{Connection, ConnectionKey, Identity},
    views::{
        Data, ReportPage, ReportQuery, Request,
        decisions::{DecisionQuery, DecisionState},
    },
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    AnyElement, App, BoxShadow, Context, Entity, FocusHandle, MouseButton, Subscription, Task,
    Window, div, point, prelude::*, px,
};

use super::{
    Beside, Browser, components as ui,
    design::{colors, tokens},
    new_pane::NewPaneEvent,
    notes, peer_inbox,
    views::{self, source::Source},
    workspace_profiles::Route,
};

/// How often the status row reads what it counts.
const COUNTS_EVERY: Duration = Duration::from_secs(30);

/// A view the status row opens over the panes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Quick {
    Decisions,
    Responses,
    Notes,
    Access,
    Usage,
    Activity,
    Team,
}

impl Quick {
    /// In the status row's first order.
    pub(super) const ALL: [Self; 7] = [
        Self::Decisions,
        Self::Responses,
        Self::Notes,
        Self::Access,
        Self::Usage,
        Self::Activity,
        Self::Team,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Decisions => "Decisions",
            Self::Responses => "Responses",
            Self::Notes => "Notes",
            Self::Access => "Access",
            Self::Usage => "Usage",
            Self::Activity => "Activity",
            Self::Team => "Team",
        }
    }

    /// Its name in the settings file.
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Decisions => "decisions",
            Self::Responses => "responses",
            Self::Notes => "notes",
            Self::Access => "access",
            Self::Usage => "usage",
            Self::Activity => "activity",
            Self::Team => "team",
        }
    }

    /// What it shows, as Settings says.
    pub(super) fn about(self) -> &'static str {
        match self {
            Self::Decisions => "What agents are waiting on you for",
            Self::Responses => "Answers to what you asked, and follow-ups",
            Self::Notes => "Notes kept on this computer, to drop on an agent",
            Self::Access => "What each agent and browser may reach",
            Self::Usage => "Tokens and cost by agent, model and CLI",
            Self::Activity => "When agents worked and what was delivered",
            Self::Team => "Start and stop agents",
        }
    }

    /// The Workspace section it shows, for the two that show one.
    fn section(self) -> Option<views::Section> {
        match self {
            Self::Decisions => Some(views::Section::Waiting),
            Self::Responses => Some(views::Section::Responses),
            _ => None,
        }
    }

    /// The view it shows, as a pane would; Notes is no pane's.
    fn view(self) -> Option<View> {
        Some(View::of(match self {
            Self::Decisions | Self::Responses => ViewKind::Reports,
            Self::Notes => return None,
            Self::Access => ViewKind::Access,
            Self::Usage => ViewKind::Usage,
            Self::Activity => ViewKind::Activity,
            Self::Team => ViewKind::Team,
        }))
    }
}

/// The quick views of one window.
#[derive(Default)]
pub(super) struct QuickViews {
    /// The profile connection the kept views read through.
    owner: Option<ConnectionKey>,
    /// Each view opened since, kept while hidden, with its events.
    kept: HashMap<Quick, (Entity<views::ViewPane>, Subscription)>,
    /// The one shown now.
    open: Option<Quick>,
    /// What the status row counts, for the shown workspace's profile.
    counts: Option<Counts>,
    /// The lifted panel's, so a field typed into in it is told apart from
    /// one under or beside it.
    focus: Option<FocusHandle>,
    /// The notes pad, once opened, with its events.
    notes: Option<(Entity<notes::NotesPad>, Subscription)>,
    /// A note is being dragged, and the agent it is over.
    note_drag: Option<Option<String>>,
}

/// What the status row counts beside Decisions and Responses for one
/// profile: its open decisions and its newest responses, read every half
/// minute while the window shows.
struct Counts {
    owner: ConnectionKey,
    identity: Identity,
    /// The decisions' read and the responses', let go off the UI thread.
    sources: Option<(Source, Source)>,
    /// The open decisions, as last read.
    open: usize,
    /// The newest responses, as last read. Which are unread is asked as the
    /// row is drawn: opening one in the inbox reads it at once.
    responses_page: Option<ReportPage>,
    _updates: Task<()>,
    /// A response opened or archived anywhere changes what is unread.
    _unread: [Subscription; 2],
}

impl Drop for Counts {
    // Stopping a read waits for its current request; never on the UI thread.
    fn drop(&mut self) {
        let sources = self.sources.take();
        std::thread::spawn(move || drop(sources));
    }
}

impl Counts {
    fn start(connection: &Connection, cx: &mut Context<Browser>) -> Option<Self> {
        let (wake, mut woken) = mpsc::unbounded();
        let source = |request| {
            let wake = wake.clone();
            Source::start_paused(connection, request, COUNTS_EVERY, move || {
                let _ = wake.unbounded_send(());
            })
            .ok()
        };
        let decisions = source(Request::Decisions(DecisionQuery::Open))?;
        let responses = source(Request::Reports(ReportQuery::Responses(None), None))?;
        let updates = cx.spawn(async move |browser, cx| {
            while woken.next().await.is_some() {
                if browser
                    .update(cx, |browser, cx| browser.take_counts(cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let unread = views::observe_unread(cx, |browser, cx| {
            if !browser.window_hidden && browser.quick.counts.is_some() {
                cx.notify();
            }
        });
        Some(Self {
            owner: connection.connection_key(),
            identity: connection.identity().clone(),
            sources: Some((decisions, responses)),
            open: 0,
            responses_page: None,
            _updates: updates,
            _unread: unread,
        })
    }

    /// Read while `active`, each count only while the status row shows it.
    fn set_active(&self, active: bool) {
        let chosen = super::settings::status_row();
        let shows = |kind| active && chosen.shown().any(|shown| shown == kind);
        if let Some((decisions, responses)) = &self.sources {
            decisions.set_active(shows(Quick::Decisions));
            responses.set_active(shows(Quick::Responses));
        }
    }

    fn unread(&self) -> usize {
        self.responses_page
            .as_ref()
            .map_or(0, |page| views::unread_responses(&self.identity, page))
    }
}

impl QuickViews {
    pub(super) fn open(&self) -> Option<Quick> {
        self.open
    }

    /// The view shown now.
    pub(super) fn shown(&self) -> Option<Entity<views::ViewPane>> {
        self.kept.get(&self.open?).map(|(pane, _)| pane.clone())
    }

    /// Whether a field in the view shown has the keys.
    pub(super) fn has_keys(&self, window: &Window, cx: &App) -> bool {
        self.open.is_some()
            && (self.focus.as_ref().is_some_and(|focus| {
                focus.contains_focused(window, cx) && !focus.is_focused(window)
            }) || self.open == Some(Quick::Notes)
                && self
                    .notes
                    .as_ref()
                    .is_some_and(|(pad, _)| pad.read(cx).has_keys(window, cx)))
    }

    /// The open notes pad's text, when Notes is the open view.
    pub(super) fn notes_focus(&self, cx: &App) -> Option<FocusHandle> {
        let (pad, _) = self
            .notes
            .as_ref()
            .filter(|_| self.open == Some(Quick::Notes))?;
        Some(pad.read(cx).body_focus(cx))
    }

    /// Whether `focus` is the panel's own handle, which only marks what is
    /// in the view and never takes the keys itself.
    pub(super) fn is_panel(&self, focus: &FocusHandle) -> bool {
        self.focus.as_ref() == Some(focus)
    }

    #[cfg(test)]
    pub(super) fn panel_for_test(&self) -> Option<FocusHandle> {
        self.focus.clone()
    }

    #[cfg(test)]
    pub(super) fn keeps(&self, kind: Quick) -> bool {
        self.kept.contains_key(&kind)
    }
}

impl Browser {
    /// The connection quick views read through: the shown workspace's
    /// profile, once it is bound.
    pub(super) fn quick_connection(&self) -> Option<Connection> {
        let space = self.layout.as_ref()?.model().workspace()?;
        match self.workspace_profiles.route(space) {
            Route::Bound(connection) => Some(connection.clone()),
            _ => None,
        }
    }

    /// Open `kind` over the panes, or close it when it is the one open.
    pub(super) fn toggle_quick(
        &mut self,
        kind: Quick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quick.open == Some(kind) {
            self.close_quick(cx);
        } else {
            self.open_quick(kind, window, cx);
        }
    }

    pub(super) fn open_quick(&mut self, kind: Quick, window: &mut Window, cx: &mut Context<Self>) {
        let connection = self.quick_connection();
        let view = kind.view();
        if view.is_some() && connection.is_none() {
            return;
        }
        if self.quick.open.is_none() && self.settings.is_none() {
            self.focus_before_overlay = window
                .focused(cx)
                .or_else(|| self.navigation.clone())
                .map(|focus| (focus.downgrade(), self.selected_pane_id()));
        }
        self.close_menus();
        let (Some(view), Some(connection)) = (view, connection) else {
            return self.open_notes(window, cx);
        };
        self.forget_quick_views_of_other_profiles(Some(connection.connection_key()), cx);
        self.hide_quick(cx);
        let pane = match self.quick.kept.get(&kind) {
            Some((pane, _)) => pane.clone(),
            None => {
                let pane = self.new_quick_view(kind, view, connection, window, cx);
                let events =
                    cx.subscribe_in(&pane, window, move |browser, pane, event, window, cx| {
                        browser.quick_event(kind, pane, event, window, cx)
                    });
                self.quick.kept.insert(kind, (pane.clone(), events));
                pane
            }
        };
        self.quick.open = Some(kind);
        let (appeared, _) = pane.read(cx).set_visible(!self.window_hidden, false, cx);
        if appeared {
            let pane = pane.downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = pane.update(cx, |pane, cx| pane.wake(cx));
            });
        }
        // Keys reach the view through the window, not a terminal under it.
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Open the notes pad, its open note's text taking the keys.
    fn open_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_quick(cx);
        let pad = match &self.quick.notes {
            Some((pad, _)) => pad.clone(),
            None => {
                let browser = cx.entity().downgrade();
                let pad = cx.new(|cx| notes::NotesPad::new(browser, window, cx));
                let events = cx.subscribe(&pad, |browser, _, event, cx| match event {
                    notes::PadEvent::Close => browser.close_quick(cx),
                });
                self.quick.notes = Some((pad.clone(), events));
                pad
            }
        };
        self.quick.open = Some(Quick::Notes);
        let focus = pad.read(cx).body_focus(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn new_quick_view(
        &self,
        kind: Quick,
        view: View,
        connection: Connection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<views::ViewPane> {
        let agents = self.active_agents().cloned().unwrap_or_default();
        let browser = cx.entity().downgrade();
        let folders: views::Folders = Rc::new(move |cx: &gpui::App| {
            browser
                .upgrade()
                .map(|browser| browser.read(cx).workspace_folders())
                .unwrap_or_default()
        });
        cx.new(|cx| {
            let mut pane =
                views::ViewPane::new_bound(view, connection, agents, folders, window, cx);
            pane.make_quick(cx);
            if let Some(section) = kind.section() {
                pane.open_on(views::Opening::Section(section), window, cx);
            }
            pane
        })
    }

    /// Hide the quick view shown, keeping it for next time; Access is read
    /// afresh, as a hidden one would keep its browser stream open.
    fn hide_quick(&mut self, cx: &mut Context<Self>) -> Option<Quick> {
        if let Some(shown) = self.quick.shown() {
            shown.read(cx).set_visible(false, true, cx);
        }
        let hidden = self.quick.open.take();
        if hidden == Some(Quick::Access) {
            self.quick.kept.remove(&Quick::Access);
        }
        hidden
    }

    /// Close the quick view shown.
    pub(super) fn close_quick(&mut self, cx: &mut Context<Self>) {
        if self.hide_quick(cx).is_some() {
            // What was answered or read there shows in the counts at once.
            if let Some(counts) = &self.quick.counts {
                counts.set_active(false);
                counts.set_active(!self.window_hidden);
            }
            // The keyboard goes back to what had it before.
            self.reset_focus = true;
            cx.notify();
        }
    }

    /// Close the quick view before a command acts on the panes under it,
    /// giving the keys back at once so what the command focuses keeps them.
    pub(super) fn close_quick_for_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick.open.is_some() {
            self.close_quick(cx);
            self.reset_focus = false;
            self.give_keys_back(window, cx);
        }
    }

    /// Let go of the kept views unless they read through `owner`, as when
    /// the shown workspace's profile changes.
    fn forget_quick_views_of_other_profiles(
        &mut self,
        owner: Option<ConnectionKey>,
        cx: &mut Context<Self>,
    ) {
        if self.quick.owner == owner {
            return;
        }
        // The notes are this computer's, not a profile's.
        if self.quick.open != Some(Quick::Notes) {
            self.close_quick(cx);
        }
        for (pane, _) in self.quick.kept.values() {
            pane.read(cx).set_visible(false, true, cx);
        }
        self.quick.kept.clear();
        self.quick.owner = owner;
    }

    /// Read the counts for `connection`'s profile while the window shows,
    /// and none for another's.
    fn follow_counts(&mut self, connection: Option<&Connection>, cx: &mut Context<Self>) {
        let owner = connection.map(Connection::connection_key);
        if self.quick.counts.as_ref().map(|counts| &counts.owner) != owner.as_ref() {
            self.quick.counts = connection.and_then(|connection| Counts::start(connection, cx));
        }
        if let Some(counts) = &self.quick.counts {
            counts.set_active(!self.window_hidden);
        }
    }

    /// Take the counts' new reads; a read that failed keeps the last count.
    fn take_counts(&mut self, cx: &mut Context<Self>) {
        let Some(counts) = &mut self.quick.counts else {
            return;
        };
        let Some((decisions, responses)) = &counts.sources else {
            return;
        };
        let (decisions, responses) = (decisions.take_update(), responses.take_update());
        let before = (counts.open, counts.unread());
        if let Some((_, Ok(Data::Decisions(page)))) = decisions {
            counts.open = page
                .items
                .iter()
                .filter(|decision| decision.state == DecisionState::Open)
                .count();
        }
        if let Some((_, Ok(Data::Reports(page)))) = responses {
            counts.responses_page = Some(page);
        }
        if (counts.open, counts.unread()) != before && !self.window_hidden {
            cx.notify();
        }
    }

    /// What the status row counts beside `kind`: the decisions and the
    /// machines asking to join that wait on you, or the unread responses.
    pub(super) fn quick_count(&self, kind: Quick, cx: &gpui::App) -> usize {
        let Some(counts) = &self.quick.counts else {
            return 0;
        };
        match kind {
            Quick::Decisions => {
                let joining = self
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.model().workspace())
                    .and_then(|space| self.join_requests.get(&space.id))
                    .filter(|(key, _, _)| *key == counts.owner)
                    .map_or(0, |(_, requests, _)| requests.read(cx).waiting.len());
                counts.open + joining
            }
            Quick::Responses => counts.unread(),
            _ => 0,
        }
    }

    /// Pause what the quick views read while the window is not visible;
    /// the next frame after it shows again resumes them.
    pub(super) fn pause_quick(&self, cx: &gpui::App) {
        if let Some(shown) = self.quick.shown() {
            shown.read(cx).set_visible(false, false, cx);
        }
        if let Some(counts) = &self.quick.counts {
            counts.set_active(false);
        }
    }

    fn quick_event(
        &mut self,
        kind: Quick,
        sender: &Entity<views::ViewPane>,
        event: &views::ViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only the view shown speaks: not one kept closed, nor one let go
        // with another profile.
        if self.quick.open != Some(kind) || self.quick.shown().as_ref() != Some(sender) {
            return;
        }
        let beside =
            |browser: &mut Self, content: Beside, window: &mut Window, cx: &mut Context<Self>| {
                browser.close_quick(cx);
                browser.open_from_quick(content, window, cx);
            };
        match event {
            views::ViewEvent::Leave => self.close_quick(cx),
            views::ViewEvent::OpenBeside(view) => {
                beside(self, Beside::View(view.clone()), window, cx)
            }
            views::ViewEvent::OpenLinkBeside(link) => beside(
                self,
                Beside::Opening(views::Opening::Link(link.clone())),
                window,
                cx,
            ),
            views::ViewEvent::RunView(session) => {
                let Some(connection) = self.quick_connection() else {
                    return;
                };
                let attachment = Attachment {
                    remote_profile: None,
                    session: session.clone(),
                    source_socket: connection.tmux_socket().to_str().map(str::to_owned),
                };
                beside(self, Beside::Session(attachment), window, cx)
            }
            views::ViewEvent::WatchBrowser(watch) => {
                let Some(connection) = self.quick_connection() else {
                    return;
                };
                let profile = connection.identity().profile_id.clone();
                self.close_quick(cx);
                self.focus_before_overlay = None;
                self.watch_browser(&profile, watch, window, cx)
            }
            views::ViewEvent::Connect => {
                self.close_quick(cx);
                self.focus_before_overlay = None;
                self.connect_from_view(window, cx);
            }
            // A field let go of the keys: they go back to the view.
            views::ViewEvent::Focus => {
                if let Some(focus) = &self.navigation {
                    window.focus(focus, cx);
                }
            }
            // Kept by the quick view itself, never saved.
            views::ViewEvent::Feed => {}
        }
    }

    /// Open what a quick view asked for in the selected pane when it holds
    /// nothing, or in a new pane beside it.
    fn open_from_quick(&mut self, content: Beside, window: &mut Window, cx: &mut Context<Self>) {
        // What it opens takes the keys, not what had them before the view.
        self.focus_before_overlay = None;
        let Some(leaf) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().pane())
            .cloned()
        else {
            self.open_in_first_tab(content, window, cx);
            return;
        };
        let empty = leaf.empty
            && leaf.attachment.is_none()
            && leaf.view.is_none()
            && !self.browser_panes.contains_key(&leaf.id);
        match (content, empty) {
            (Beside::Opening(opening), true) => {
                self.open_workspace_on(&leaf.id, opening, window, cx)
            }
            (Beside::View(view), true) => {
                self.open_view(&leaf.id, view, window, cx);
            }
            (content, _) => self.open_beside(&leaf.id, content, window, cx),
        }
    }

    /// In a workspace awaiting its first tab, open what a quick view asked
    /// for as that tab, as if chosen in its finder.
    fn open_in_first_tab(&mut self, content: Beside, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self
            .draft
            .as_ref()
            .filter(|_| self.first_tab())
            .map(|draft| draft.leaf.id.clone())
        else {
            return;
        };
        let Some(owner) = self.pane_owner(&pane) else {
            return;
        };
        let event = match content {
            Beside::View(view) => NewPaneEvent::OpenView(view),
            Beside::Session(attachment) => NewPaneEvent::Attach(attachment.session),
            Beside::Opening(views::Opening::Section(section)) => NewPaneEvent::OpenSection(section),
            Beside::Opening(views::Opening::Link(link)) => NewPaneEvent::OpenLink(link),
        };
        self.choose_in_draft(&event, None, owner, window, cx);
    }

    /// Move the quick view shown into a pane: the selected one when it is
    /// empty, or a new one beside it.
    fn pop_out_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.quick.open else {
            return;
        };
        self.close_quick(cx);
        let content = match (kind.section(), kind.view()) {
            (Some(section), _) => Beside::Opening(views::Opening::Section(section)),
            (None, Some(view)) => Beside::View(view),
            (None, None) => return,
        };
        self.open_from_quick(content, window, cx);
    }

    /// Follow the shown workspace: its profile's counts, and its quick views
    /// alone, closed while its content cannot show.
    pub(super) fn sync_quick(&mut self, cx: &mut Context<Self>) {
        let connection = self.quick_connection();
        self.follow_counts(connection.as_ref(), cx);
        let owner = connection.map(|c| c.connection_key());
        // A view switched off in Settings leaves the row, so it closes.
        let switched_off = self.quick.open().is_some_and(|open| {
            !super::settings::status_row()
                .shown()
                .any(|kind| kind == open)
        });
        let notes = self.quick.open == Some(Quick::Notes);
        if (!notes && (owner.is_none() || self.profile_content_unavailable())) || switched_off {
            self.close_quick(cx);
        }
        self.forget_quick_views_of_other_profiles(owner, cx);
    }

    /// The quick view shown, lifted over the panes above the status row; a
    /// press beside it closes it.
    pub(super) fn quick_layer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let focus = self
            .quick
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let t = tokens();
        if self.quick.open == Some(Quick::Notes) {
            let (pad, _) = self.quick.notes.as_ref()?;
            let panel = lifted_panel(&focus, t.size.notes_width, t.size.notes_height, cx)
                .child(pad.clone());
            return Some(self.lifted_layer(panel, cx));
        }
        let pane = self.quick.shown()?;
        // Access says which profile it shows, which may load after it opens.
        let profile = self.layout.as_ref().and_then(|layout| {
            let space = layout.model().workspace()?;
            self.workspace_profiles
                .profile_name(space)
                .map(str::to_owned)
        });
        pane.update(cx, |pane, cx| {
            pane.place_connections(profile.as_deref(), window, cx)
        });
        let shown = !self.window_hidden;
        let (appeared, _) = pane.read(cx).set_visible(shown, false, cx);
        if appeared {
            let pane = pane.downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = pane.update(cx, |pane, cx| pane.wake(cx));
            });
        }
        let can_pop_out = self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.model().pane().is_some());
        let actions = div()
            .absolute()
            .top_0()
            .right(px(t.space.s10))
            .h(px(t.size.quick_header))
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .when(can_pop_out, |el| {
                el.child(
                    ui::icon_button("quick-pop-out", "arrow-up-right")
                        .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Open in a pane")).into())
                        .on_click(
                            cx.listener(|browser, _, window, cx| browser.pop_out_quick(window, cx)),
                        ),
                )
            })
            .child(
                ui::icon_button("quick-close", "chevron-down")
                    .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Close")).into())
                    .on_click(cx.listener(|browser, _, _, cx| browser.close_quick(cx))),
            );
        let panel = lifted_panel(&focus, t.size.quick_width, t.size.quick_height, cx)
            .child(pane)
            .child(actions);
        Some(self.lifted_layer(panel, cx))
    }

    /// The layer a quick view is lifted in, above the status row; a press
    /// beside the view closes it.
    fn lifted_layer(&self, panel: gpui::Stateful<gpui::Div>, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens();
        div()
            .id("quick-layer")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom(px(t.size.status_row))
            .flex()
            .flex_col()
            .justify_end()
            .items_center()
            .pt(px(t.space.s24))
            .px(px(t.space.s24))
            .pb(px(t.space.s16))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|browser, _, _, cx| browser.close_quick(cx)),
            )
            .child(panel)
            .into_any_element()
    }

    /// As the panel's Connect a profile: Connections opens on its connect
    /// popover.
    pub(super) fn connect_from_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connect = self.connections_workspace().and_then(|space| {
            let (key, _, _) = self.peer_inboxes.get(&space.id)?;
            Some((space.id.clone(), key.clone(), peer_inbox::Opening::Connect))
        });
        let target = self.creation_target();
        if self.open_connections(target.as_ref(), None, false, window, cx) && connect.is_some() {
            self.peer_to_open = connect;
        }
    }
}

impl Browser {
    /// A note is on its way to an agent: none is under it yet.
    pub(super) fn note_drag_began(&mut self, cx: &mut Context<Self>) {
        self.quick.note_drag = Some(None);
        cx.notify();
    }

    /// Whether the pointer holds a note.
    pub(super) fn note_dragging(&self, cx: &App) -> bool {
        self.quick.note_drag.is_some() && cx.has_active_drag()
    }

    /// A note let go of anywhere but an agent, or cancelled, is no longer
    /// held, so a later drag of something else is not taken for one.
    pub(super) fn forget_note_drag(&mut self, cx: &App) {
        if !cx.has_active_drag() {
            self.quick.note_drag = None;
        }
    }

    /// The held note is `over` agent `name`'s row, or has left it.
    pub(super) fn note_over(&mut self, name: &str, over: bool, cx: &mut Context<Self>) {
        let Some(under) = &mut self.quick.note_drag else {
            return;
        };
        let here = under.as_deref() == Some(name);
        if over && !here {
            *under = Some(name.to_owned());
            cx.notify();
        } else if !over && here {
            *under = None;
            cx.notify();
        }
    }

    /// What the held note says under its name, and whether it is over an
    /// agent.
    pub(super) fn note_drop_hint(&self) -> (String, bool) {
        if let Some(Some(agent)) = &self.quick.note_drag {
            return (format!("Release to send to {agent}"), true);
        }
        let shown = self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.model().show_agents);
        let hint = if !shown || self.active_agents().is_none() {
            "Turn Agents on to drop it on one"
        } else if self.agents_collapsed {
            "Open the Agents list to drop it on one"
        } else {
            "Drop it on an agent"
        };
        (hint.into(), false)
    }

    /// Send the note dropped on `agent`, through the shown workspace's
    /// profile, whose agents the list shows; the pad says what became of it.
    pub(super) fn send_note(
        &mut self,
        drag: &notes::NoteDrag,
        agent: &str,
        cx: &mut Context<Self>,
    ) {
        self.quick.note_drag = None;
        if drag.browser != cx.entity_id() {
            return;
        }
        let (Some((pad, _)), Some(note)) = (&self.quick.notes, notes::note(drag.note)) else {
            return;
        };
        let pad = pad.clone();
        let Some(connection) = self.quick_connection() else {
            pad.update(cx, |pad, cx| {
                pad.say_why(
                    "This workspace has no profile to reach its agents through.",
                    cx,
                )
            });
            return;
        };
        let (agent, text) = (agent.to_owned(), note.message());
        pad.update(cx, |pad, cx| pad.say_sending(&agent, cx));
        let pad = pad.downgrade();
        cx.spawn(async move |_, cx| {
            let outcome = {
                let agent = agent.clone();
                cx.background_executor()
                    .spawn(async move {
                        agent_interface_roster::feedback::tell(&connection, &agent, &text)
                    })
                    .await
            };
            if matches!(
                outcome,
                agent_interface_roster::feedback::Outcome::Accepted(_)
            ) {
                cx.update(|cx| notes::mark_sent(note.id, &agent, cx));
            }
            let _ = pad.update(cx, |pad, cx| pad.sent(&agent, outcome, cx));
        })
        .detach();
    }
}

/// The lifted panel a quick view is drawn in, at most `width` by `height`.
fn lifted_panel(
    focus: &FocusHandle,
    width: f32,
    height: f32,
    cx: &mut Context<Browser>,
) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id("quick-view")
        .track_focus(focus)
        .relative()
        .w_full()
        .max_w(px(width))
        .h_full()
        .max_h(px(height))
        .rounded(px(t.radius.popover))
        .overflow_hidden()
        .border(px(t.size.hairline))
        .border_color(c.line_strong)
        .bg(c.surface)
        .shadow(vec![BoxShadow {
            color: c.shadow.into(),
            offset: point(px(0.0), px(t.size.popover_shadow_offset)),
            blur_radius: px(t.size.popover_shadow_blur),
            spread_radius: px(0.0),
            inset: false,
        }])
        // A click in the view gives it the keys, unless a field in it
        // takes them.
        .capture_any_mouse_down(
            cx.listener(|browser, event: &gpui::MouseDownEvent, window, cx| {
                if event.button == MouseButton::Left
                    && let Some(focus) = &browser.navigation
                {
                    window.focus(focus, cx);
                }
            }),
        )
        // A press stays in the view, and never focuses the panel itself.
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
}
