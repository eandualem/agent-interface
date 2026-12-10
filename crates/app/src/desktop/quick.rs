//! Quick views: Decisions, Responses, Access, Usage and Activity, opened from
//! the status row and lifted over the panes, closed as easily. Each is the
//! view a pane shows, kept while the workspace's profile stays, so it opens
//! again where it was left; pop out moves it into a pane.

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
    AnyElement, BoxShadow, Context, Entity, MouseButton, Subscription, Task, Window, div, point,
    prelude::*, px,
};

use super::{
    Beside, Browser, components as ui,
    design::{colors, tokens},
    peer_inbox,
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
    Access,
    Usage,
    Activity,
}

impl Quick {
    /// In the order the status row shows them.
    pub(super) const ALL: [Self; 5] = [
        Self::Decisions,
        Self::Responses,
        Self::Access,
        Self::Usage,
        Self::Activity,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Decisions => "Decisions",
            Self::Responses => "Responses",
            Self::Access => "Access",
            Self::Usage => "Usage",
            Self::Activity => "Activity",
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

    /// The view it shows, as a pane would.
    fn view(self) -> View {
        View::of(match self {
            Self::Decisions | Self::Responses => ViewKind::Reports,
            Self::Access => ViewKind::Access,
            Self::Usage => ViewKind::Usage,
            Self::Activity => ViewKind::Activity,
        })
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
}

/// What the status row counts beside Decisions and Responses for one
/// profile: its open decisions and its newest responses, read every half
/// minute while the window shows.
struct Counts {
    owner: ConnectionKey,
    identity: Identity,
    decisions: Source,
    responses: Source,
    /// The open decisions, as last read.
    open: usize,
    /// The newest responses, as last read. Which are unread is asked as the
    /// row is drawn: opening one in the inbox reads it at once.
    responses_page: Option<ReportPage>,
    _updates: Task<()>,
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
        Some(Self {
            owner: connection.connection_key(),
            identity: connection.identity().clone(),
            decisions,
            responses,
            open: 0,
            responses_page: None,
            _updates: updates,
        })
    }

    fn set_active(&self, active: bool) {
        self.decisions.set_active(active);
        self.responses.set_active(active);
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
        let Some(connection) = self.quick_connection() else {
            return;
        };
        self.close_menus();
        self.forget_quick_views_of_other_profiles(Some(connection.connection_key()), cx);
        if let Some(shown) = self.quick.shown() {
            shown.read(cx).set_visible(false, true, cx);
        }
        let pane = match self.quick.kept.get(&kind) {
            Some((pane, _)) => pane.clone(),
            None => {
                let pane = self.new_quick_view(kind, connection, window, cx);
                let events =
                    cx.subscribe_in(&pane, window, move |browser, _, event, window, cx| {
                        browser.quick_event(kind, event, window, cx)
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

    fn new_quick_view(
        &self,
        kind: Quick,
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
                views::ViewPane::new_bound(kind.view(), connection, agents, folders, window, cx);
            pane.make_quick(cx);
            if let Some(section) = kind.section() {
                pane.open_on(views::Opening::Section(section), window, cx);
            }
            pane
        })
    }

    /// Close the quick view shown, keeping it for next time.
    pub(super) fn close_quick(&mut self, cx: &mut Context<Self>) {
        if let Some(shown) = self.quick.shown() {
            shown.read(cx).set_visible(false, true, cx);
        }
        if self.quick.open.take().is_some() {
            // What was answered or read there shows in the counts at once.
            if let Some(counts) = &self.quick.counts {
                counts.set_active(false);
                counts.set_active(!self.window_hidden);
            }
            // The keyboard goes back to the selected pane.
            self.reset_focus = true;
            cx.notify();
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
        self.close_quick(cx);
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
        let before = (counts.open, counts.unread());
        if let Some((_, Ok(Data::Decisions(page)))) = counts.decisions.take_update() {
            counts.open = page
                .items
                .iter()
                .filter(|decision| decision.state == DecisionState::Open)
                .count();
        }
        if let Some((_, Ok(Data::Reports(page)))) = counts.responses.take_update() {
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
        event: &views::ViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A view kept from another profile says nothing.
        if !self.quick.kept.contains_key(&kind) {
            return;
        }
        let selected = self.selected_pane_id();
        let beside =
            |browser: &mut Self, content: Beside, window: &mut Window, cx: &mut Context<Self>| {
                if let Some(pane) = &selected {
                    browser.close_quick(cx);
                    browser.open_beside(pane, content, window, cx);
                }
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
                self.watch_browser(&profile, watch, window, cx)
            }
            views::ViewEvent::Connect => {
                self.close_quick(cx);
                self.connect_from_view(window, cx);
            }
            // Kept by the quick view itself, never saved.
            views::ViewEvent::Feed | views::ViewEvent::Focus => {}
        }
    }

    /// Move the quick view shown into a pane: the selected one when it is
    /// empty, or a new one beside it.
    fn pop_out_quick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.quick.open else {
            return;
        };
        let Some(leaf) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().pane())
            .cloned()
        else {
            return;
        };
        self.close_quick(cx);
        let empty = leaf.empty && leaf.attachment.is_none() && leaf.view.is_none();
        match (kind.section(), empty) {
            (Some(section), true) => {
                self.open_workspace_on(&leaf.id, views::Opening::Section(section), window, cx)
            }
            (None, true) => {
                self.open_view(&leaf.id, kind.view(), window, cx);
            }
            (Some(section), false) => self.open_beside(
                &leaf.id,
                Beside::Opening(views::Opening::Section(section)),
                window,
                cx,
            ),
            (None, false) => self.open_beside(&leaf.id, Beside::View(kind.view()), window, cx),
        }
    }

    /// The quick view shown, lifted over the panes above the status row; a
    /// press beside it closes it.
    pub(super) fn quick_layer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // Another profile's views go as its workspace goes.
        let connection = self.quick_connection();
        self.follow_counts(connection.as_ref(), cx);
        let owner = connection.map(|c| c.connection_key());
        if owner.is_none() || self.profile_content_unavailable() {
            self.close_quick(cx);
        }
        if owner.is_some() {
            self.forget_quick_views_of_other_profiles(owner, cx);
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
        let (t, c) = (tokens(), colors());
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
        let panel = div()
            .id("quick-view")
            .relative()
            .w_full()
            .max_w(px(t.size.quick_width))
            .h_full()
            .max_h(px(t.size.quick_height))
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
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(pane)
            .child(actions);
        Some(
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
                .into_any_element(),
        )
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
