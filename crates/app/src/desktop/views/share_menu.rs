//! Share the Document or Sheet a reader shows with a connected profile, or
//! save it as a file.
//!
//! The menu lists the profile's connections from the window's shared peer
//! overview, so it reads nothing of its own. Choosing one sends the revision
//! shown under a request key kept for a retry; the service refuses with a
//! reason written for the person, which its row shows as given. Saving is
//! the reader's: the menu says which format was chosen.
use crate::desktop::components::Scrolling as _;
use std::time::Instant;

use agent_interface_roster::origin::Origin;
use agent_interface_roster::profiles::{AddError, Connection, Error, peers as api};
use agent_interface_roster::sheets::Format;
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

/// Save what the reader shows as a file: a Document as it is, a Sheet in
/// the format chosen.
pub(in crate::desktop) struct Save(pub Option<Format>);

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

/// What became of a share, for the revision it sent.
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

/// What the person reads of `outcome` under the name of the profile it
/// went to.
fn says(outcome: &Outcome, shown: &Shown) -> String {
    match outcome {
        Outcome::Sending => "Sharing\u{2026}".into(),
        Outcome::Shared => "Waits for their review".into(),
        Outcome::Refused(reason) => format!("Not shared: {}", sentence(reason)),
        Outcome::Unknown(why) => {
            format!("Not known whether the {} reached them: {why}", shown.noun())
        }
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

/// What became of a share from the service's answer. `unsure`: an earlier try
/// of it has no known outcome, which a home that moves says nothing of.
fn outcome(result: Result<(), AddError>, unsure: bool) -> Outcome {
    match result {
        Ok(()) => Outcome::Shared,
        Err(AddError::Refused(reason)) => Outcome::Refused(reason),
        Err(AddError::NeedsPro(feature)) => Outcome::Refused(feature.needs_pro().into()),
        // Every refusal of a share says why; a bare 404 is a service from
        // before shares, which has no route for them.
        Err(AddError::Connection(Error::Refused(404))) => Outcome::Refused(
            "this Agent Interface Core can\u{2019}t share Documents or Sheets yet".into(),
        ),
        Err(AddError::Connection(error)) if unsure && let Some(said) = error.home_repeated() => {
            Outcome::Unknown(said.into())
        }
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
    /// The last share to each profile of each revision: an Unknown one
    /// keeps the key its Retry sends again.
    outcomes: Vec<(Sending, Outcome)>,
    /// Why a file of the revision it was for was not saved.
    unsaved: Option<(Shown, String)>,
    /// The bar has room for the button's icon only.
    narrow: bool,
    /// The reader has the file to save; a Document still reading does not.
    saveable: bool,
    /// The room under the reader's bar, which the menu stays in, as the
    /// reader's other bar menus do.
    room: super::reader_bar::Room,
    /// Sharing without Pro: the card beside the menu.
    gate: gate::ShareGate,
    /// Optional focus handle restored on Share button and menu clicks so an
    /// elevated Sheet control does not drop grid keyboard focus.
    return_focus: Option<gpui::FocusHandle>,
}

impl EventEmitter<Connect> for ShareMenu {}
impl EventEmitter<Save> for ShareMenu {}

impl ShareMenu {
    pub fn new(connection: Connection) -> Self {
        Self {
            connection,
            inbox: None,
            shown: None,
            open: false,
            dismissed: None,
            outcomes: Vec::new(),
            unsaved: None,
            narrow: false,
            saveable: true,
            room: Default::default(),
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

    /// Whether the bar has room for the button's word, or its icon only.
    pub fn set_narrow(&mut self, narrow: bool) {
        self.narrow = narrow;
    }

    /// The room under the bar, which the menu stays in; a longer one scrolls.
    pub(super) fn set_room(&mut self, room: &super::reader_bar::Room) {
        self.room = room.clone();
    }

    /// Whether the reader has what it shows as a file to save.
    pub fn set_saveable(&mut self, saveable: bool) {
        self.saveable = saveable;
    }

    /// The reader could not save `shown` as a file, for `why`: the bar says
    /// so beside the button while it shows that revision.
    pub fn not_saved(&mut self, shown: Shown, why: String, cx: &mut Context<Self>) {
        self.unsaved = Some((shown, why));
        cx.notify();
    }

    /// Whether the menu's list is drawn, which native page content must not
    /// cover.
    pub fn is_open(&self) -> bool {
        self.open && self.shown.is_some()
    }

    /// The list opens by itself, as once Pro turns on.
    #[cfg(test)]
    pub(super) fn reopen_for_test(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        cx.notify();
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
        self.outcomes
            .iter()
            .any(|(_, outcome)| *outcome == Outcome::Sending)
    }

    /// The outcome of `sending`'s share, if it is still the last to its
    /// profile of its revision.
    fn outcome_of(&mut self, sending: &Sending) -> Option<&mut Outcome> {
        self.outcomes
            .iter_mut()
            .find(|(last, _)| last == sending)
            .map(|(_, outcome)| outcome)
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
        // The menu stays open on the row, which says how it goes; this
        // share replaces the last to the same profile of the same revision.
        let unsure = matches!(self.outcome_of(&sending), Some(Outcome::Unknown(_)));
        self.outcomes.retain(|(last, _)| {
            (&last.shown, &last.generation) != (&sending.shown, &sending.generation)
        });
        self.outcomes.push((sending.clone(), Outcome::Sending));
        cx.notify();
        let connection = self.connection.clone();
        let request = sending.clone();
        let sent = cx
            .background_executor()
            .spawn(async move { request.send(&connection) });
        cx.spawn(async move |menu, cx| {
            let result = sent.await;
            let _ = menu.update(cx, |menu, cx| {
                let mine = menu.outcome_of(&sending).is_some();
                if mine && matches!(result, Err(AddError::NeedsPro(_))) {
                    menu.outcomes.retain(|(last, _)| *last != sending);
                    // Only over the item it was for: the reader may have
                    // moved on meanwhile.
                    if menu.shown.as_ref() == Some(&sending.shown) {
                        menu.refused_for_pro(cx);
                    }
                    cx.notify();
                    return;
                }
                let outcome = outcome(result.map(|_| ()), unsure);
                // A later share replaced this one: its outcome is not shown.
                if let Some(slot) = menu.outcome_of(&sending) {
                    *slot = outcome;
                }
                if let Some((inbox, _)) = &menu.inbox {
                    inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask the reader to save what it shows, in `format` for a Sheet.
    fn save(&mut self, format: Option<Format>, cx: &mut Context<Self>) {
        self.open = false;
        self.close_gate();
        self.unsaved = None;
        cx.emit(Save(format));
        cx.notify();
    }
}

impl Render for ShareMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let Some(shown) = self.shown.clone() else {
            return div();
        };
        // Saving needs nothing more, so Share always shows; its profiles do
        // where Connections are read, or Pro would open them.
        let inbox = self.inbox(cx);
        let summary = inbox.read(cx).summary.clone();
        let gated = pro::without(cx).is_some();
        let mut row = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6));
        // Why the last file of this revision was not saved.
        if let Some((_, why)) = self.unsaved.as_ref().filter(|(s, _)| *s == shown) {
            let tip = why.clone();
            row = row.child(
                div()
                    .id("share-unsaved")
                    .flex()
                    .min_w_0()
                    .max_w(px(t.size.share_note))
                    .items_center()
                    .gap(px(t.space.s6))
                    .child(ui::icon("triangle-alert", t.size.icon - 2.0, c.attention))
                    .child(
                        ui::text(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(c.attention_text),
                            &t.text.status,
                        )
                        .child(why.clone()),
                    )
                    .tooltip(move |_, cx| {
                        cx.new(|_| ui::Tip::new(tip.clone()).max_width(tokens().size.share_note))
                            .into()
                    }),
            );
        }
        let mut button = trigger(self.narrow).on_click(cx.listener(|menu, _, window, cx| {
            menu.restore_focus(window, cx);
            // A press on the button of the menu it just closed only
            // closes it.
            let dismissed = ui::just_dismissed(&mut menu.dismissed, ());
            menu.open = !menu.open && !dismissed;
            cx.notify();
        }));
        if self.open {
            let peers = summary.as_ref().map(|summary| connected(&summary.overview));
            let none = peers.as_ref().is_none_or(Vec::is_empty);
            let welcome = if self.gate.welcome && none {
                self.welcome_card(cx)
            } else {
                None
            };
            let content = match welcome {
                Some(welcome) => welcome,
                None => {
                    let menu = self.menu(gated, peers, &shown, cx);
                    // The card goes beside the menu, or in its place where
                    // the pane is too narrow for both.
                    let wide = t.size.share_menu + t.size.connect_popover + 4.0 * t.space.s12;
                    let across = self.room.across();
                    let narrow = across.unwrap_or(f32::from(window.viewport_size().width)) < wide;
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
            // Kept inside the window, as a card is tall, and the menu in
            // the pane.
            let shift = self.room.fit("share-menu", t.size.share_menu).1;
            let popover = div()
                .absolute()
                .top(px(t.size.reader_control + t.space.s8))
                .right(px(-shift))
                .child(self.room.watch("share-menu", shift))
                .child(
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .snap_to_window_with_margin(px(t.space.s8))
                        .child(
                            div()
                                .id("share-popover")
                                .debug_selector(|| "share-popover".into())
                                .relative()
                                .occlude()
                                .on_mouse_down_out(cx.listener(|menu, _, _, cx| {
                                    menu.open = false;
                                    menu.close_gate();
                                    menu.dismissed = Some(((), Instant::now()));
                                    cx.notify();
                                }))
                                .child(self.room.measure_menu())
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

/// The bar's Share button: its icon and word, or its icon alone when
/// `narrow`.
fn trigger(narrow: bool) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let button = div()
        .id("share-open")
        .debug_selector(|| "share-open".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .h(px(t.size.reader_control))
        .cursor_pointer()
        .hover(|el| el.bg(ui::wash(false)))
        .role(gpui::accesskit::Role::Button)
        .aria_label("Share");
    if narrow {
        return button
            .w(px(t.size.reader_control))
            .rounded(px(t.radius.icon_button))
            .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Share")).into())
            .child(ui::icon("share-2", t.size.icon, c.muted));
    }
    ui::text(
        button
            .gap(px(t.space.s6))
            .px(px(t.space.s10))
            .rounded(px(t.radius.tab))
            .text_color(c.text_2),
        &t.text.body,
    )
    .font_weight(t.text.row_selected.weight())
    .child(ui::icon("share-2", t.size.icon - 1.0, c.text_2))
    .child("Share")
}

/// A filled button inside the menu: Share or Retry beside a profile, or,
/// `small`, a format to save as. One that is not `ready` looks off, as any
/// other button.
fn pill(
    ready: bool,
    id: impl Into<SharedString>,
    words: &'static str,
    small: bool,
) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let id = id.into();
    let (height, pad, style) = if small {
        (t.size.action, t.space.s8, &t.text.meta)
    } else {
        (t.size.reader_control, t.space.s10, &t.text.body)
    };
    ui::text(
        div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(height))
            .px(px(pad))
            .rounded(px(t.radius.icon_button))
            .bg(ui::wash(false))
            .text_color(c.text)
            .whitespace_nowrap()
            .when(ready, |el| el.cursor_pointer())
            .when(!ready, |el| el.cursor_default())
            // Always registered, so the hover stays tracked.
            .hover(|el| if ready { el.bg(ui::wash(true)) } else { el }),
        style,
    )
    .font_weight(t.text.row_selected.weight())
    .when(!ready, |el| {
        ui::button_off(el, ui::Button::Quiet).border_color(c.menu_line)
    })
    .child(words)
}

impl ShareMenu {
    /// The menu: the connected profiles, or for a person without Pro its
    /// one tagged entry, then saving it as a file. `peers` is `None` where
    /// Connections are not read.
    fn menu(
        &self,
        gated: bool,
        peers: Option<Vec<(String, String)>>,
        shown: &Shown,
        cx: &mut Context<Self>,
    ) -> crate::desktop::components::Scrolls {
        let (t, c) = (tokens(), colors());
        let saving = self.saving(shown, cx);
        // The width fitted, not the popovers' least.
        let mut menu = ui::menu()
            .min_w_0()
            .id("share-menu")
            .debug_selector(|| "share-menu".into())
            .w(px(self.room.fit("share-menu", t.size.share_menu).0))
            .max_h(px(self.room.menu_height()))
            .scrolls_y();
        if gated {
            menu = menu
                .child(self.pro_entry(cx).flex_shrink_0())
                .when(saving.is_some(), |menu| {
                    menu.child(ui::menu_rule().flex_shrink_0())
                });
        } else if let Some(peers) = peers {
            menu = menu.child(
                ui::text(
                    div()
                        .flex_shrink_0()
                        .h(px(t.size.menu_heading))
                        .px(px(t.space.s8))
                        .flex()
                        .items_center()
                        .text_color(c.muted),
                    &t.text.status,
                )
                .child("Share with"),
            );
            if peers.is_empty() {
                menu = menu.child(
                    ui::text(
                        div()
                            .flex_shrink_0()
                            .px(px(t.space.s8))
                            .py(px(t.space.s6))
                            .text_color(c.muted),
                        &t.text.status,
                    )
                    .child("No profile is connected. Connect one in Connections."),
                );
            }
            // A profile no longer connected keeps the row of its share
            // here, without Share.
            let gone: Vec<_> = self
                .outcomes
                .iter()
                .filter(|(s, _)| {
                    s.shown == *shown && !peers.iter().any(|(g, _)| *g == s.generation)
                })
                .map(|(s, _)| (s.generation.clone(), s.name.clone()))
                .collect();
            for (generation, name) in peers {
                menu = menu.child(self.peer(generation, name, true, shown, cx));
            }
            for (generation, name) in gone {
                menu = menu.child(self.peer(generation, name, false, shown, cx));
            }
            if saving.is_some() {
                menu = menu.child(ui::menu_rule().flex_shrink_0());
            }
        }
        menu.children(saving)
    }

    /// A profile: its letter, its name with how the last share to it went,
    /// and Share, Retry or a check; one no longer `connected` has neither
    /// Share nor Retry.
    fn peer(
        &self,
        generation: String,
        name: String,
        connected: bool,
        shown: &Shown,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        // Peer names are the peers' own: a long one ellipsizes in its row.
        let letter: String = name
            .chars()
            .next()
            .into_iter()
            .flat_map(char::to_uppercase)
            .collect();
        let last = self
            .outcomes
            .iter()
            .find(|(sending, _)| sending.shown == *shown && sending.generation == generation);
        let said = last.map(|(_, outcome)| {
            let color = match outcome {
                Outcome::Refused(_) | Outcome::Unknown(_) => c.attention_text,
                Outcome::Sending | Outcome::Shared => c.muted,
            };
            let words = says(outcome, shown);
            let tip = words.clone();
            ui::text(
                div()
                    .id(SharedString::from(format!("share-says-{generation}")))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(color),
                &t.text.status,
            )
            .tooltip(move |_, cx| {
                cx.new(|_| ui::Tip::new(tip.clone()).max_width(tokens().size.share_note))
                    .into()
            })
            .child(words)
        });
        let busy = self.sending();
        let end = match last {
            Some((_, Outcome::Sending)) => div()
                .flex_shrink_0()
                .child(ui::sending_spinner("share-sending"))
                .into_any_element(),
            Some((_, Outcome::Shared)) => div()
                .flex()
                .flex_shrink_0()
                .justify_center()
                .w(px(t.size.reader_control))
                .child(ui::icon("check", t.size.icon, c.ok))
                .into_any_element(),
            _ if !connected => div().into_any_element(),
            // The same request again, under its key.
            Some((sending, Outcome::Unknown(_))) => {
                let again = sending.clone();
                pill(!busy, format!("share-retry-{generation}"), "Retry", false)
                    .on_click(cx.listener(move |menu, _, window, cx| {
                        cx.stop_propagation();
                        menu.restore_focus(window, cx);
                        menu.share(again.clone(), cx);
                    }))
                    .into_any_element()
            }
            _ => {
                let (name, shown) = (name.clone(), shown.clone());
                let id = format!("share-with-{generation}");
                let sheet = matches!(shown, Shown::Sheet { .. });
                pill(!busy, id, "Share", false)
                    .when(sheet, |el| {
                        el.tooltip(|_, cx| {
                            cx.new(|_| ui::Tip::new("Shares the whole workbook, every tab."))
                                .into()
                        })
                    })
                    .on_click(cx.listener(move |menu, _, window, cx| {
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
                    }))
                    .into_any_element()
            }
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .min_h(px(t.size.peer_row))
            .pl(px(t.space.s8))
            .pr(px(t.space.s6))
            .child(
                ui::text(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .size(px(t.size.share_mark))
                        .rounded(px(t.radius.tab))
                        .bg(ui::wash(true))
                        .text_color(c.text),
                    &t.text.label,
                )
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(letter),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(name),
                    )
                    .children(said),
            )
            .child(end)
    }

    /// Saving what the reader shows: a Document as a file, a Sheet in the
    /// format chosen.
    fn saving(&self, shown: &Shown, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (t, c) = (tokens(), colors());
        if !self.saveable {
            return None;
        }
        if let Shown::Document { .. } = shown {
            let row =
                super::reader_bar::menu_row("share-save-file", "download", "Save as a file", None);
            return Some(
                row.on_click(cx.listener(|menu, _, window, cx| {
                    cx.stop_propagation();
                    menu.restore_focus(window, cx);
                    menu.save(None, cx);
                }))
                .into_any_element(),
            );
        }
        let mut row = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s4))
            .h(px(t.size.share_save))
            .pl(px(t.space.s10))
            .pr(px(t.space.s6))
            .child(div().flex_1().text_color(c.text).child("Save as"));
        for (format, words) in [
            (Format::Xlsx, "XLSX"),
            (Format::Csv, "CSV"),
            (Format::Tsv, "TSV"),
            (Format::Json, "JSON"),
        ] {
            let id = format!("share-save-{}", format.name());
            row = row.child(pill(true, id, words, true).on_click(cx.listener(
                move |menu, _, window, cx| {
                    cx.stop_propagation();
                    menu.restore_focus(window, cx);
                    menu.save(Some(format), cx);
                },
            )));
        }
        Some(row.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::{FakeCore, FakeReply};
    use std::time::Duration;

    #[gpui::test]
    fn a_share_to_another_profile_keeps_the_retry_of_the_first(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let server = FakeCore::start("share-peers");
        // The reply to the first profile is lost.
        server.route(
            "POST",
            "/api/peer-connections/a/shares",
            FakeReply::raw(503, ""),
        );
        let shown = Shown::Document { revision_id: 7 };
        let menu = cx.new(|cx| {
            let mut menu = ShareMenu::new(server.connection());
            menu.show(Some(shown.clone()), cx);
            menu
        });
        let to = |generation: &str| Sending {
            generation: generation.into(),
            name: generation.to_uppercase(),
            shown: shown.clone(),
            key: format!("key-{generation}"),
        };
        let answered = |cx: &mut gpui::TestAppContext| {
            let start = Instant::now();
            loop {
                cx.run_until_parked();
                if menu.read_with(cx, |menu, _| !menu.sending()) {
                    return;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "the share is answered"
                );
                std::thread::yield_now();
            }
        };

        menu.update(cx, |menu, cx| menu.share(to("a"), cx));
        answered(cx);
        menu.update(cx, |menu, cx| menu.share(to("b"), cx));
        answered(cx);

        menu.read_with(cx, |menu, _| {
            let (sending, outcome) = menu
                .outcomes
                .iter()
                .find(|(sending, _)| sending.generation == "a")
                .expect("the first profile keeps its outcome");
            assert!(matches!(outcome, Outcome::Unknown(_)), "{outcome:?}");
            assert_eq!(sending.key, "key-a", "its Retry sends the same key");
        });
    }

    /// Not taken is final for a first try only: a retry says nothing of the one
    /// whose reply was lost.
    #[test]
    fn a_moving_home_leaves_an_unknown_share_unknown() {
        for error in [Error::HomeMoving { retry_after: 30 }, Error::HomeMoved] {
            assert_eq!(
                outcome(Err(error.into()), false),
                Outcome::Refused(error.home_refusal().unwrap().into())
            );
            assert_eq!(
                outcome(Err(error.into()), true),
                Outcome::Unknown(error.home_repeated().unwrap().into())
            );
        }
    }
}
