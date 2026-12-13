//! Share the Document or Sheet a reader shows with a connected profile.
//!
//! The menu lists the profile's connections from the window's shared peer
//! overview, so it reads nothing of its own. Choosing one sends the revision
//! shown under a request key kept for a retry; the service refuses with a
//! reason written for the person, which the reader shows as given.
use std::time::Instant;

use agent_interface_roster::origin::Origin;
use agent_interface_roster::profiles::{AddError, Connection, Error, peers as api};
use gpui::{
    Context, Entity, EventEmitter, SharedString, Subscription, Window, div, prelude::*, px,
};

use super::connections::known_as;
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    peer_inbox::{Inbox, failure},
    pro,
};

mod gate;

/// Connect a profile, from the menu of a person with nobody to share with.
pub(in crate::desktop) struct Connect;

/// Where a Document or Sheet came from, for its reader's bar: kept from a
/// share, by the name the connection had then, as plain text. One made here,
/// or from an origin this client does not know, says nothing.
pub(super) fn origin_label(origin: Option<&Origin>) -> Option<String> {
    match origin? {
        Origin::Share {
            peer_name: Some(name),
            ..
        } if !name.trim().is_empty() => Some(format!("From {}", name.trim())),
        Origin::Share { .. } => Some("From a connected profile".into()),
        Origin::Unknown => None,
    }
}

/// That word, drawn quietly beside the reader's actions.
pub(super) fn origin_line(origin: Option<&Origin>) -> Option<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let label = origin_label(origin)?;
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .min_w_0()
            .max_w(px(t.size.share_note))
            .child(ui::icon("share-2", t.size.icon - 2.0, c.muted))
            .child(
                ui::text(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c.muted),
                    &t.text.meta,
                )
                .child(label),
            ),
    )
}

/// The revision a reader shows, which a share sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Shown {
    Document {
        revision_id: u64,
    },
    Sheet {
        sheet_id: String,
        revision_id: String,
    },
}

impl Shown {
    fn noun(&self) -> &'static str {
        match self {
            Self::Document { .. } => "document",
            Self::Sheet { .. } => "sheet",
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Document { .. } => "Document",
            Self::Sheet { .. } => "Sheet",
        }
    }
}

/// One share: to whom, of what, under which request key.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sending {
    generation: String,
    name: String,
    shown: Shown,
    key: String,
}

impl Sending {
    fn send(&self, connection: &Connection) -> Result<api::Share, AddError> {
        let revision = match &self.shown {
            Shown::Document { revision_id } => api::Shared::Document {
                revision_id: i64::try_from(*revision_id).map_err(|_| Error::Invalid)?,
            },
            // The revision read, which is what the person chose to share.
            Shown::Sheet {
                sheet_id,
                revision_id,
            } => api::Shared::Sheet {
                sheet_id,
                revision_id: Some(revision_id),
            },
        };
        connection.share_with_peer(&self.generation, &revision, &self.key)
    }
}

/// What became of the last share, for the revision it sent.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Outcome {
    Sending,
    Shared,
    /// The service refused it and said why; nothing was stored.
    Refused(String),
    /// The reply was lost: it may have been shared. A retry sends the same
    /// request under the same key.
    Unknown(String),
}

/// What the person reads of `outcome` for `sending`.
fn says(outcome: &Outcome, sending: &Sending) -> (String, Option<&'static str>) {
    let (name, noun) = (&sending.name, sending.shown.noun());
    match outcome {
        Outcome::Sending => (format!("Sharing with {name}"), None),
        Outcome::Shared => (
            format!("Shared with {name} · it waits for their review"),
            Some("check"),
        ),
        Outcome::Refused(reason) => (
            format!("Not shared with {name}: {}", sentence(reason)),
            Some("triangle-alert"),
        ),
        Outcome::Unknown(why) => (
            format!("Not known whether the {noun} reached {name}: {why}"),
            Some("triangle-alert"),
        ),
    }
}

/// The service's reason as the end of a sentence.
fn sentence(reason: &str) -> String {
    let reason = reason.trim().trim_end_matches('.');
    format!("{reason}.")
}

/// The connections a share can go to now, by name.
fn connected(overview: &api::Overview) -> Vec<(String, String)> {
    overview
        .connections
        .iter()
        .filter(|p| p.state == "connected")
        .map(|p| {
            (
                p.connection.generation.clone(),
                known_as(p.name(), &p.connection.peer_id),
            )
        })
        .collect()
}

/// Whether `error` may have come after the service stored the share.
fn lost(error: &Error) -> bool {
    matches!(
        error,
        Error::Invalid | Error::Unavailable | Error::Refused(500..=599)
    )
}

/// What became of a share from the service's answer.
fn outcome(result: Result<(), AddError>) -> Outcome {
    match result {
        Ok(()) => Outcome::Shared,
        Err(AddError::Refused(reason)) => Outcome::Refused(reason),
        Err(AddError::NeedsPro(feature)) => Outcome::Refused(feature.needs_pro().into()),
        // Every refusal of a share says why; a bare 404 is a service from
        // before shares, which has no route for them.
        Err(AddError::Connection(Error::Refused(404))) => Outcome::Refused(
            "this Agent Interface Core can\u{2019}t share Documents or Sheets yet".into(),
        ),
        Err(AddError::Connection(error)) if lost(&error) => Outcome::Unknown(failure(error)),
        Err(AddError::Connection(error)) => Outcome::Refused(failure(error)),
    }
}

pub(in crate::desktop) struct ShareMenu {
    connection: Connection,
    /// The profile's peer overview, taken when first drawn.
    inbox: Option<(Entity<Inbox>, Subscription)>,
    /// The revision the reader shows now.
    shown: Option<Shown>,
    open: bool,
    dismissed: Option<((), Instant)>,
    last: Option<(Sending, Outcome)>,
    /// Sharing without Pro: the card beside the menu.
    gate: gate::ShareGate,
    /// Optional focus handle restored on Share button and menu clicks so an
    /// elevated Sheet control does not drop grid keyboard focus.
    return_focus: Option<gpui::FocusHandle>,
}

impl EventEmitter<Connect> for ShareMenu {}

impl ShareMenu {
    pub fn new(connection: Connection) -> Self {
        Self {
            connection,
            inbox: None,
            shown: None,
            open: false,
            dismissed: None,
            last: None,
            gate: gate::ShareGate::default(),
            return_focus: None,
        }
    }

    pub fn with_focus(mut self, focus: gpui::FocusHandle) -> Self {
        self.return_focus = Some(focus);
        self
    }

    fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = &self.return_focus {
            window.focus(focus, cx);
        }
    }

    /// Set what the reader shows; a change closes the menu, and a reader
    /// that shows nothing sets `None`, so the menu never opens by itself
    /// when the same revision is shown again.
    pub fn show(&mut self, shown: Option<Shown>, cx: &mut Context<Self>) {
        if self.shown != shown {
            // Closing an open list lets the page show again.
            if self.is_open() {
                cx.notify();
            }
            self.shown = shown;
            self.open = false;
            self.close_gate();
        }
    }

    /// Whether the menu's list is drawn, which native page content must not
    /// cover.
    pub fn is_open(&self) -> bool {
        self.open && self.shown.is_some()
    }

    /// Close the list, as Escape does. Whether it was open.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.is_open();
        if open {
            self.open = false;
            self.close_gate();
            cx.notify();
        }
        open
    }

    fn sending(&self) -> bool {
        matches!(self.last, Some((_, Outcome::Sending)))
    }

    fn inbox(&mut self, cx: &mut Context<Self>) -> Entity<Inbox> {
        if let Some((inbox, _)) = &self.inbox {
            return inbox.clone();
        }
        let inbox = Inbox::shared(&self.connection, cx);
        let watch = cx.observe(&inbox, |_, _, cx| cx.notify());
        self.inbox = Some((inbox.clone(), watch));
        inbox
    }

    fn share(&mut self, sending: Sending, cx: &mut Context<Self>) {
        // One share at a time, and only of the revision shown now.
        if self.sending() || self.shown.as_ref() != Some(&sending.shown) {
            return;
        }
        self.open = false;
        self.last = Some((sending.clone(), Outcome::Sending));
        cx.notify();
        let connection = self.connection.clone();
        let request = sending.clone();
        let sent = cx
            .background_executor()
            .spawn(async move { request.send(&connection) });
        cx.spawn(async move |menu, cx| {
            let result = sent.await;
            let _ = menu.update(cx, |menu, cx| {
                let mine = menu.last.as_ref().is_some_and(|(last, _)| *last == sending);
                if mine && matches!(result, Err(AddError::NeedsPro(_))) {
                    menu.last = None;
                    // Only over the item it was for: the reader may have
                    // moved on meanwhile.
                    if menu.shown.as_ref() == Some(&sending.shown) {
                        menu.refused_for_pro(cx);
                    }
                    cx.notify();
                    return;
                }
                let outcome = outcome(result.map(|_| ()));
                // A later share replaced this one: its outcome is not shown.
                if mine {
                    menu.last = Some((sending, outcome));
                }
                if let Some((inbox, _)) = &menu.inbox {
                    inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ShareMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let Some(shown) = self.shown.clone() else {
            return div();
        };
        // Without Connections, or before they are read, there is nothing to
        // share with: the reader offers none, unless Pro would open them or
        // has just been turned on.
        let inbox = self.inbox(cx);
        let summary = inbox.read(cx).summary.clone();
        let gated = pro::without(cx).is_some();
        if summary.is_none() && !gated && !self.gate.welcome && !self.holding(cx) {
            // A list left open draws nothing now, but would still keep the
            // page under it hidden.
            if self.open {
                self.open = false;
                self.close_gate();
                // Told while the window draws, the page would stay hidden.
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
            return div();
        }
        let mut row = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6));
        // The last share's word, while the reader shows what it sent.
        if let Some((sending, outcome)) = self.last.as_ref().filter(|(s, _)| s.shown == shown) {
            let (text, mark) = says(outcome, sending);
            // As a connection's cards tone their state lines.
            let (mark_color, text_color) = match outcome {
                Outcome::Shared => (c.ok, c.muted),
                Outcome::Sending => (c.muted, c.muted),
                Outcome::Refused(_) | Outcome::Unknown(_) => (c.attention, c.attention_text),
            };
            let tip = text.clone();
            row = row.child(
                div()
                    .id("share-outcome")
                    .flex()
                    .min_w_0()
                    .max_w(px(t.size.share_note))
                    .items_center()
                    .gap(px(t.space.s6))
                    .child(match mark {
                        Some(mark) => {
                            ui::icon(mark, t.size.icon - 2.0, mark_color).into_any_element()
                        }
                        None => ui::sending_spinner("share-sending").into_any_element(),
                    })
                    .child(
                        ui::text(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(text_color),
                            &t.text.status,
                        )
                        .child(text),
                    )
                    .tooltip(move |_, cx| {
                        cx.new(|_| ui::Tip::new(tip.clone()).max_width(tokens().size.share_note))
                            .into()
                    }),
            );
            if matches!(outcome, Outcome::Unknown(_)) {
                let again = sending.clone();
                row = row.child(
                    ui::text_action("share-retry", "Retry").on_click(cx.listener(
                        move |menu, _, window, cx| {
                            menu.restore_focus(window, cx);
                            menu.share(again.clone(), cx);
                        },
                    )),
                );
            }
        }
        let busy = self.sending();
        let mut button = ui::action("share-open", "share-2", "Share")
            .debug_selector(|| "share-open".into())
            .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
            .when(busy, |el| el.opacity(0.5).cursor_default())
            .when(!busy, |el| {
                el.on_click(cx.listener(|menu, _, window, cx| {
                    menu.restore_focus(window, cx);
                    // A press on the button of the menu it just closed only
                    // closes it.
                    let dismissed = ui::just_dismissed(&mut menu.dismissed, ());
                    menu.open = !menu.open && !dismissed;
                    cx.notify();
                }))
            });
        if self.open && !busy {
            let peers = summary
                .as_ref()
                .map(|summary| connected(&summary.overview))
                .unwrap_or_default();
            let welcome = if self.gate.welcome && peers.is_empty() {
                self.welcome_card(cx)
            } else {
                None
            };
            let content = match welcome {
                Some(welcome) => welcome,
                None => {
                    let menu = self.menu(gated, peers, &shown, cx);
                    // The card goes beside the menu, or in its place where
                    // the window is too narrow for both.
                    let wide = t.size.share_note + t.size.connect_popover + 4.0 * t.space.s12;
                    let narrow = window.viewport_size().width < px(wide);
                    match self.pro_card(window, cx) {
                        Some(card) if narrow => card,
                        card => div()
                            .flex()
                            .flex_row_reverse()
                            .items_start()
                            .gap(px(t.space.s12))
                            .child(menu)
                            .children(card),
                    }
                }
            };
            // Kept inside the window, as a card is tall.
            let popover = div()
                .absolute()
                .top(px(t.size.action + t.space.s4))
                .right_0()
                .child(
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .snap_to_window_with_margin(px(t.space.s8))
                        .child(
                            div()
                                .id("share-popover")
                                .occlude()
                                .on_mouse_down_out(cx.listener(|menu, _, _, cx| {
                                    menu.open = false;
                                    menu.close_gate();
                                    menu.dismissed = Some(((), Instant::now()));
                                    cx.notify();
                                }))
                                .child(content),
                        ),
                );
            button = button
                .relative()
                .child(gpui::deferred(popover).with_priority(1));
        }
        row.child(button)
    }
}

impl ShareMenu {
    /// The menu: the connected profiles, or for a person without Pro its
    /// one tagged entry.
    fn menu(
        &self,
        gated: bool,
        peers: Vec<(String, String)>,
        shown: &Shown,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        // Peer names are the peers' own: a long one ellipsizes in its row.
        let mut menu = ui::menu()
            .id("share-menu")
            .max_w(px(t.size.share_note))
            .child(ui::menu_heading("SHARE WITH"));
        if gated {
            return menu.child(self.pro_entry(cx));
        }
        if peers.is_empty() {
            menu = menu.child(
                ui::text(
                    div()
                        .px(px(t.space.s10))
                        .py(px(t.space.s6))
                        .max_w(px(t.size.share_note))
                        .text_color(c.muted),
                    &t.text.status,
                )
                .child("No profile is connected. Connect one in Connections."),
            );
        }
        for (generation, name) in peers {
            let id = SharedString::from(format!("share-with-{generation}"));
            let (label, shown) = (name.clone(), shown.clone());
            menu = menu.child(ui::menu_item(id, None, label, None).on_click(cx.listener(
                move |menu, _, window, cx| {
                    cx.stop_propagation();
                    menu.restore_focus(window, cx);
                    // A new share gets a new key; Retry keeps its own.
                    let sending = Sending {
                        generation: generation.clone(),
                        name: name.clone(),
                        shown: shown.clone(),
                        key: uuid::Uuid::now_v7().simple().to_string(),
                    };
                    menu.share(sending, cx);
                },
            )));
        }
        menu
    }
}
