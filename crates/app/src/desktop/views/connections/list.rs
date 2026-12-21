//! The Connections list: every connection and request in fixed groups, the
//! page the pane opens on. A row opens its connection's page.
use super::live::{self, Change, Form};
use super::peers::{self, Badge};
use super::rules;
use super::*;
use crate::desktop::peer_inbox::{Selection, Summary};
use agent_interface_roster::profiles::peers as api;
use api::{Direction, Policy};

/// Where a row is listed. The order is fixed; a group with no rows is not
/// drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Group {
    /// A request to this profile, or a connection with messages to review.
    NeedsYou,
    Connected,
    /// A request this profile sent that waits for its answer.
    Waiting,
    /// Declined, expired, stopped or disconnected.
    Ended,
}

impl Group {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Connected => "Connected",
            Self::Waiting => "Waiting for them",
            Self::Ended => "Ended",
        }
    }
}

/// What a row stands for.
#[derive(Clone, Copy, Debug)]
pub(super) enum Record<'a> {
    Request(&'a api::Invitation),
    /// A connection and how many of its records wait for review.
    Connection(&'a api::Peer, usize),
}

/// One row of the list.
#[derive(Clone, Debug)]
pub(super) struct Row<'a> {
    pub selection: Selection,
    pub group: Group,
    pub record: Record<'a>,
}

impl Row<'_> {
    pub(super) fn name(&self) -> Option<&str> {
        match self.record {
            Record::Request(r) => r.name(),
            Record::Connection(p, _) => p.name(),
        }
    }

    /// The name the profile gave itself.
    pub(super) fn display_name(&self) -> Option<&str> {
        match self.record {
            Record::Request(r) => r.display_name.as_deref(),
            Record::Connection(p, _) => p.display_name.as_deref(),
        }
    }

    /// Whether the owner can name it: a connection while it is up, or a
    /// request this profile sent while it waits.
    pub(super) fn renamable(&self) -> bool {
        self.connected().is_some() || self.group == Group::Waiting
    }

    pub(super) fn peer_id(&self) -> &str {
        match self.record {
            Record::Request(r) => &r.peer_id,
            Record::Connection(p, _) => &p.connection.peer_id,
        }
    }

    fn incoming(&self) -> bool {
        matches!(self.record, Record::Request(r) if r.direction == Direction::Incoming && r.state == "pending")
    }

    /// The connection, while it is up.
    fn connected(&self) -> Option<&api::Peer> {
        match self.record {
            Record::Connection(p, _) if p.state == "connected" => Some(p),
            _ => None,
        }
    }
}

/// What a row says at its right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum State {
    /// A tag in the badge's tone.
    Tag(String, Badge),
    /// A dot and how many records wait for review.
    Count(usize),
    /// A connection's two gates, incoming then outgoing.
    Gates(Policy, Policy),
}

/// The rows for `summary` in list order: requests not yet accepted, then
/// connections, each group's rows kept in the order Agent Interface Core gives.
pub(super) fn rows(summary: &Summary) -> Vec<Row<'_>> {
    let overview = &summary.overview;
    let requests = overview
        .invitations
        .iter()
        .filter(|r| r.state != "accepted")
        .map(|r| Row {
            selection: Selection::Request(r.request_id.clone()),
            group: match (r.direction, r.state.as_str()) {
                (Direction::Incoming, "pending") => Group::NeedsYou,
                (Direction::Outgoing, "pending") => Group::Waiting,
                _ => Group::Ended,
            },
            record: Record::Request(r),
        });
    let connections = overview.connections.iter().map(|p| {
        let count = summary.count(&p.connection.generation);
        Row {
            selection: Selection::Peer(p.connection.clone()),
            group: if count > 0 {
                Group::NeedsYou
            } else if p.state == "connected" {
                Group::Connected
            } else {
                Group::Ended
            },
            record: Record::Connection(p, count),
        }
    });
    let mut rows: Vec<_> = requests.chain(connections).collect();
    rows.sort_by_key(|row| row.group);
    rows
}

/// A state's word in sentence case, for a state this version does not know.
fn word(state: &str) -> String {
    rules::sentence(&state.replace('_', " "))
}

/// What a row says at its right.
pub(super) fn state(row: &Row) -> State {
    let tag = |label: &str, badge| State::Tag(label.to_owned(), badge);
    match row.record {
        Record::Request(r) => match (r.direction, r.state.as_str()) {
            (Direction::Incoming, "pending") => tag("Wants to connect", Badge::Waiting),
            (Direction::Outgoing, "pending") => tag("Pending", Badge::Quiet),
            (_, "declined") => tag("Declined", Badge::Failed),
            (_, "expired") => match r.ended.as_ref().map(|e| e.reason) {
                None | Some(api::RequestEndReason::Lapsed) => tag("Expired", Badge::Quiet),
                Some(api::RequestEndReason::Superseded) => tag("Replaced", Badge::Quiet),
                Some(api::RequestEndReason::Refused) => tag("Refused", Badge::Failed),
                Some(api::RequestEndReason::Unknown) => tag("Ended", Badge::Quiet),
            },
            (_, state) => State::Tag(word(state), Badge::Quiet),
        },
        Record::Connection(_, count) if count > 0 => State::Count(count),
        Record::Connection(p, _) => match p.state.as_str() {
            "connected" => State::Gates(p.gates.incoming, p.gates.outgoing),
            "revocation_pending" if p.revocation_failure.is_some() => tag("Stopped", Badge::Failed),
            "revocation_pending" => tag("Stopped", Badge::Quiet),
            "disconnected" if p.disconnect_reason.is_some() => tag("Ended", Badge::Failed),
            "disconnected" => tag("Disconnected", Badge::Quiet),
            state => State::Tag(word(state), Badge::Quiet),
        },
    }
}

/// The words under a row's name, in parts: the fingerprint first for a
/// profile without a name and for a request to this one, then the state.
/// `today` dates a request's expiry.
pub(super) fn meta(row: &Row, today: chrono::NaiveDate) -> Vec<String> {
    let when = |stamp: Option<&str>| stamp.and_then(|at| rules::when(at, today));
    // Words, then when they happened if the service kept it.
    let dated = |words: &str, at: Option<String>| match at {
        Some(at) => format!("{words} · {at}"),
        None => words.to_owned(),
    };
    let words = match row.record {
        Record::Request(r) => match (r.direction, r.state.as_str()) {
            (Direction::Incoming, "pending") => when(r.requested_at.as_deref())
                .map(|at| format!("asked {at}"))
                .unwrap_or_default(),
            (Direction::Outgoing, "pending") => {
                let sent = match rules::underway(r, chrono::Utc::now(), today) {
                    Some(underway) => underway.words().to_owned(),
                    None => when(r.requested_at.as_deref())
                        .map_or("Waiting for them".to_owned(), |at| {
                            format!("Request sent {at}")
                        }),
                };
                match rules::expiry(&r.expires_at, today) {
                    Some((_, when)) if when == "today" => format!("{sent} · expires today"),
                    Some((_, when)) => format!("{sent} · expires {when}"),
                    None => sent,
                }
            }
            (Direction::Incoming, "declined") => {
                dated("You declined their request", when(r.answered_at.as_deref()))
            }
            (_, "declined") => dated("They declined your request", when(r.answered_at.as_deref())),
            (_, "expired") => match r.ended.as_ref().map(|e| (e.reason, e.code.as_deref())) {
                None | Some((api::RequestEndReason::Lapsed, _)) => {
                    dated("Expired", when(Some(&r.expires_at)))
                }
                Some((api::RequestEndReason::Superseded, _)) => {
                    "Replaced by another request".into()
                }
                Some((api::RequestEndReason::Refused, Some("payload_too_large"))) => {
                    "Refused: too large to deliver".into()
                }
                Some((api::RequestEndReason::Refused, _)) => "Refused before delivery".into(),
                Some((api::RequestEndReason::Unknown, _)) => "Ended".into(),
            },
            (_, state) => dated(&word(state), when(r.answered_at.as_deref())),
        },
        Record::Connection(p, _) => match p.state.as_str() {
            "connected" => dated(
                "Connected",
                p.last_message_at
                    .as_deref()
                    .and_then(|at| rules::when_short(at, today))
                    .map(|at| format!("last message {at}")),
            ),
            "revocation_pending" if p.revocation_failure.is_some() => {
                "The disconnect didn\u{2019}t go through".into()
            }
            _ => dated(&ended(p), when(p.ended_at.as_deref())),
        },
    };
    let unnamed = row.name().is_none_or(|n| n.trim().is_empty());
    let mut parts = Vec::with_capacity(2);
    if unnamed || row.incoming() {
        parts.push(rules::fingerprint(row.peer_id()));
    }
    if !words.is_empty() {
        parts.push(words);
    }
    parts
}

/// Who ended a connection that no longer carries messages, in words.
pub(super) fn ended(p: &api::Peer) -> String {
    match (p.state.as_str(), p.ended_by) {
        ("revocation_pending", _) | (_, Some(api::EndedBy::Local)) => "You disconnected".into(),
        ("disconnected", _) if p.disconnect_reason.is_some() => {
            "This connection is no longer active".into()
        }
        (_, Some(api::EndedBy::Relay)) => "This connection is no longer active".into(),
        (_, Some(api::EndedBy::Peer)) => "They disconnected".into(),
        ("disconnected", _) => "Disconnected".into(),
        (state, _) => word(state),
    }
}

/// Whether `row` shows under the filter: Needs you only, and a query
/// matched against its name and connection ID.
fn shown(row: &Row, needs_you: bool, query: &str) -> bool {
    (!needs_you || row.group == Group::NeedsYou)
        && (query.trim().is_empty() || peers::matches(row.name(), row.peer_id(), query))
}

/// From this many rows, the list offers its filter.
const FILTER_FROM: usize = 5;

impl Pane {
    /// The rows the list shows now, in its order.
    fn visible_rows<'a>(&self, all: Vec<Row<'a>>, cx: &gpui::App) -> Vec<Row<'a>> {
        if all.len() < FILTER_FROM {
            return all;
        }
        // A narrow list draws no filter field, so its text does not apply.
        let query = if self.width == peers::Width::Narrow {
            String::new()
        } else {
            self.filter.read(cx).value().to_owned()
        };
        all.into_iter()
            .filter(|row| shown(row, self.needs_you, &query))
            .collect()
    }

    /// Open a row's page, the keyboard staying on the pane so Escape comes
    /// back to the row.
    pub(super) fn open_row(
        &mut self,
        target: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cursor = Some(target.clone());
        self.keep_focus(&self.root_focus.clone(), window, cx);
        self.pick(Some(target), cx);
    }

    /// Back from a connection's page to the list, on its row.
    pub(super) fn back_to_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor = self.live.selected.clone();
        self.pick(None, cx);
        self.keep_focus(&self.list_focus.clone(), window, cx);
        self.reveal.focus_moved(window, cx);
    }

    /// From a connection's page, the previous or next row in list order.
    pub(super) fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(summary) = self.summary() else {
            return;
        };
        let rows = rows(&summary);
        let Some(at) = rows
            .iter()
            .position(|row| Some(&row.selection) == self.live.selected.as_ref())
        else {
            return;
        };
        if let Some(row) = at.checked_add_signed(by).and_then(|i| rows.get(i)) {
            let next = row.selection.clone();
            self.cursor = Some(next.clone());
            self.pick(Some(next), cx);
        }
    }

    /// Where a page stands in its group: the group, and the page's place
    /// and the group's size.
    pub(super) fn place_in_group(&self, summary: &Summary) -> Option<(Group, usize, usize)> {
        let rows = rows(summary);
        let row = rows
            .iter()
            .find(|row| Some(&row.selection) == self.live.selected.as_ref())?;
        let group: Vec<_> = rows.iter().filter(|r| r.group == row.group).collect();
        let at = group.iter().position(|r| r.selection == row.selection)? + 1;
        Some((row.group, at, group.len()))
    }

    /// Once the list shows the request just sent, its row takes the cursor
    /// and the keyboard.
    pub(super) fn focus_new_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = &self.focus_new else {
            return;
        };
        let Some(request) = self.overview().and_then(|o| {
            o.invitations
                .iter()
                .find(|r| {
                    &r.peer_id == peer && r.direction == Direction::Outgoing && r.state == "pending"
                })
                .map(|r| r.request_id.clone())
        }) else {
            return;
        };
        self.focus_new = None;
        self.cursor = Some(Selection::Request(request));
        let pane = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = pane.update(cx, |pane, cx| {
                pane.keep_focus(&pane.list_focus.clone(), window, cx);
                cx.notify();
            });
        });
    }

    /// Open the connect popover, or close it when it is open.
    pub(super) fn toggle_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connecting() || ui::just_dismissed(&mut self.dismissed, Menu::Connect) {
            self.close_connect(cx);
            return;
        }
        self.connect_failure = None;
        self.show_form(Form::Connect, window, cx);
    }

    /// Up and Down move through the rows shown, Enter opens one.
    fn list_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(summary) = self.summary() else {
            return false;
        };
        let shown: Vec<Selection> = self
            .visible_rows(rows(&summary), cx)
            .into_iter()
            .map(|row| row.selection)
            .collect();
        let at = shown.iter().position(|s| Some(s) == self.cursor.as_ref());
        let next = match (key, at) {
            ("down", None) => shown.first(),
            ("up", None) => shown.last(),
            ("down", Some(i)) => shown.get(i + 1).or(shown.get(i)),
            ("up", Some(i)) => shown.get(i.saturating_sub(1)),
            ("enter", Some(i)) => {
                let target = shown[i].clone();
                self.open_row(target, window, cx);
                return true;
            }
            _ => return false,
        };
        self.cursor = next.cloned();
        self.reveal.focus_moved(window, cx);
        cx.notify();
        true
    }

    /// The list page: its heading, the filter, one notice, the groups, or
    /// what the list says when it has nothing to show.
    pub(super) fn list_page(
        &self,
        summary: &Summary,
        notice: Option<Div>,
        can_send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let narrow = self.width == peers::Width::Narrow;
        let local = summary.overview.local_id.clone();
        let all = rows(summary);
        let total = all.len();
        let needing = all.iter().filter(|r| r.group == Group::NeedsYou).count();
        let rows = self.visible_rows(all, cx);
        let scroll = self.list_scroll("connections-list-scroll", window, cx);
        if total == 0 {
            return self.no_connections(&local, can_send, window, cx);
        }
        let mut column = div()
            .child(self.list_heading(&local, narrow, can_send, window, cx))
            .children(notice.map(|notice| notice.mt(px(t.space.s8))));
        if total >= FILTER_FROM {
            column = column.child(self.filter_row(total, needing, narrow, cx));
        }
        if rows.is_empty() {
            let query = !self.filter.read(cx).value().trim().is_empty();
            let (title, body, label) = if query {
                (
                    "No matching connections",
                    "Names and connection IDs are searched.",
                    "Clear filter",
                )
            } else {
                ("Nothing needs you", "", "Show all")
            };
            let clear = self.live_button(
                "clear-filter",
                label,
                ui::Button::Secondary,
                cx,
                |pane, window, cx| {
                    pane.keep_focus(&pane.entry.clone(), window, cx);
                    pane.needs_you = false;
                    pane.filter.update(cx, |field, cx| field.clear(cx));
                    cx.notify();
                },
            );
            return self.page(
                column.child(
                    div().pt(px(t.space.s24)).child(ui::empty_state(
                        ui::empty_tile("search", c.selected, c.muted),
                        title,
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(t.space.s12))
                            .when(!body.is_empty(), |el| el.child(body))
                            .child(clear),
                    )),
                ),
                narrow,
                &scroll,
            );
        }
        let focused = self.list_focus.is_focused(window);
        let today = chrono::Local::now().date_naive();
        let lone_request = total == 1 && rows[0].group == Group::Waiting;
        let mut groups = div()
            .id("connection-groups")
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                // Keys typed in a row's name field are the field's.
                if pane.rename_input.read(cx).focus.is_focused(window) {
                    return;
                }
                if !key.modifiers.modified() && pane.list_key(key.key.as_str(), window, cx) {
                    cx.stop_propagation();
                }
            }))
            .flex()
            .flex_col();
        let mut i = 0;
        while i < rows.len() {
            let group = rows[i].group;
            let end = rows[i..]
                .iter()
                .position(|r| r.group != group)
                .map_or(rows.len(), |n| i + n);
            let mut card = ui::group_card();
            for (n, row) in rows[i..end].iter().enumerate() {
                let on = self.cursor.as_ref() == Some(&row.selection);
                // The row the keyboard is on scrolls into view.
                let reveal = on.then(|| self.reveal.within(&self.list_focus, &scroll));
                card = card.child(
                    self.row(row, n > 0, on, focused, narrow, today, can_send, cx)
                        .relative()
                        .children(reveal),
                );
            }
            groups = groups.child(group_label(group, end - i)).child(card).when(
                lone_request,
                |el| {
                    el.child(
                        ui::text(
                            div()
                                .px(px(t.space.s4))
                                .pt(px(t.space.s8))
                                .text_color(c.muted),
                            &t.text.meta,
                        )
                        .child(
                            "No message flows until they accept. Open the request to name it or withdraw it.",
                        ),
                    )
                },
            );
            i = end;
        }
        self.page(column.child(groups), narrow, &scroll)
    }

    /// The scrolling page around a column, its margins narrower on a
    /// narrow pane.
    fn page(&self, column: Div, narrow: bool, scroll: &gpui::ScrollHandle) -> Div {
        let t = tokens();
        div().flex_1().min_h_0().flex().child(
            ui::grouped_page("connections-list", column)
                .track_scroll(scroll)
                .when(narrow, |page| page.px(px(t.space.s14))),
        )
    }

    /// The list's title, what it holds, Copy my ID and Connect a profile
    /// with its popover under it.
    fn list_heading(
        &self,
        local: &str,
        narrow: bool,
        can_send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = tokens();
        let profile = self.profile_name.as_deref().map_or_else(
            || "this profile\u{2019}s".to_owned(),
            |name| format!("{name}\u{2019}s"),
        );
        let line = if narrow {
            String::new()
        } else {
            format!("Other profiles that {profile} agents can message. You decide what crosses.")
        };
        let copy: gpui::AnyElement = if narrow {
            let copied = self.copied.as_deref() == Some("copy-my-id");
            let mine = local.to_owned();
            ui::interaction_icon_button(
                "copy-my-id",
                if copied { "check" } else { "copy" },
                "Copy my ID",
            )
            .tab_stop(true)
            .on_click(cx.listener(move |p, _, _, cx| p.copy("copy-my-id".into(), mine.clone(), cx)))
            .into_any_element()
        } else {
            let copied = self.copied.as_deref() == Some("copy-my-id");
            let mine = local.to_owned();
            self.live_icon_button(
                "copy-my-id",
                if copied { "check" } else { "copy" },
                if copied { "Copied" } else { "Copy my ID" },
                ui::Button::Secondary,
                cx,
                move |p, _, cx| p.copy("copy-my-id".into(), mine.clone(), cx),
            )
            .into_any_element()
        };
        let c = colors();
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s12))
            .px(px(t.space.s4))
            .pt(px(t.space.s20))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        ui::text(div().text_color(c.text), &t.text.page_title).child("Connections"),
                    )
                    .when(!line.is_empty(), |el| {
                        el.child(ui::text(div().text_color(c.muted), &t.text.status).child(line))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(copy)
                    .child(self.connect_anchor(local, can_send, window, cx)),
            )
    }

    /// Connect a profile, with its popover under it, right edges aligned.
    fn connect_anchor(
        &self,
        local: &str,
        can_send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = tokens();
        let button = self
            .live_icon_button(
                "connect-profile",
                "plus",
                "Connect a profile",
                ui::Button::Primary,
                cx,
                // Sending is paused while Agent Interface Core isn't answering.
                move |pane, window, cx| {
                    if can_send || pane.connecting() {
                        pane.toggle_connect(window, cx)
                    }
                },
            )
            .when(!can_send, |el| el.opacity(0.35))
            // A request held for Pro: the sign-in goes on with the popover
            // closed, and shows here until it resolves.
            .when(!self.connecting() && self.held_busy(cx), |el| {
                el.child(ui::spinner("connect-held", colors().on_accent))
            })
            .track_focus(&self.entry);
        div()
            .relative()
            .child(button)
            .when(self.connecting(), |el| {
                el.child(
                    gpui::deferred(
                        div()
                            .absolute()
                            .top(px(t.size.button + t.space.s4))
                            .right_0()
                            .child(
                                // Kept inside the window: from the empty view the
                                // button sits low, and a Free popover is tall.
                                gpui::anchored()
                                    .anchor(gpui::Anchor::TopRight)
                                    .snap_to_window_with_margin(px(t.space.s8))
                                    .child(self.connect_panel(local, can_send, window, cx)),
                            ),
                    )
                    .with_priority(1),
                )
            })
    }

    /// All and Needs you, and the filter field.
    fn filter_row(&self, total: usize, needing: usize, narrow: bool, cx: &Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let segment = |id: &'static str, label: String, needs_you: bool| {
            ui::segment(id, label, self.needs_you == needs_you)
                .focusable()
                .tab_stop(true)
                .focus_visible(|el| {
                    el.border(px(tokens().size.focus_ring))
                        .border_color(colors().focus)
                })
                .on_click(cx.listener(move |pane, _, _, cx| {
                    pane.needs_you = needs_you;
                    cx.notify();
                }))
        };
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .px(px(t.space.s4))
            .pt(px(t.space.s14))
            .child(
                ui::segments()
                    .border(px(t.size.hairline))
                    .border_color(colors().line_strong)
                    .child(segment("filter-all", format!("All · {total}"), false))
                    .child(segment(
                        "filter-needs-you",
                        format!("Needs you · {needing}"),
                        true,
                    )),
            )
            .when(!narrow, |el| {
                el.child(
                    ui::field_frame(false)
                        .flex_1()
                        .max_w(px(t.size.access_filter))
                        .h(px(t.size.chip + t.space.s4))
                        .child(ui::icon("search", t.size.glance_icon, c.muted))
                        .child(hinted(&self.filter, "Filter connections", cx)),
                )
            })
    }

    /// What the list says with nothing in it: how to connect a profile.
    fn no_connections(
        &self,
        local: &str,
        can_send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let profile = self.profile_name.as_deref().unwrap_or("this profile");
        // Centred while it fits; in a short window it scrolls from the top.
        div().flex_1().min_h_0().flex().child(
            div()
                .id("no-connections")
                .size_full()
                .overflow_y_scroll()
                .child(ui::empty_state(
            ui::empty_tile("link-2", c.selected, c.muted),
            "No profile connections yet",
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(t.space.s12))
                .child(format!(
                    "Connect {profile} to another Agent Interface Core profile so your agents can message each other. You review what crosses in each direction."
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_center()
                        .gap(px(t.space.s8))
                        .child(self.connect_anchor(local, can_send, window, cx))
                        .child(self.copy_button(
                            "copy-my-id",
                            "Copy my ID",
                            local.to_owned(),
                            false,
                            cx,
                        )),
                )
                .child(
                    ui::text(div().text_color(c.muted), &t.text.meta)
                        .child("Either of you can send the request. The other accepts."),
                )
                .children(self.free_line(cx)),
        )
            .h_auto()
            .min_h_full()),
        )
    }

    /// One row: mark, name and meta, its state, and a slot whose chevron
    /// becomes More under the pointer or the keyboard.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        row: &Row,
        ruled: bool,
        on: bool,
        focused: bool,
        narrow: bool,
        today: chrono::NaiveDate,
        can_send: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let ended = row.group == Group::Ended;
        let id = match &row.selection {
            Selection::Request(id) => format!("row-request-{id}"),
            Selection::Peer(g) => format!("row-peer-{}", g.generation),
        };
        let group = SharedString::from(format!("{id}-group"));
        let mut parts = meta(row, today);
        if narrow && parts.len() > 1 {
            parts.drain(..parts.len() - 1);
        }
        let renaming = self.renaming_at(&row.selection).cloned();
        let name = self.name_of(row);
        let unnamed = name.is_none_or(|n| n.trim().is_empty());
        let meta = ui::text(
            div()
                .flex()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(c.muted),
            &t.text.meta,
        )
        // Each part may shrink, so the last one ends in an ellipsis.
        .children(parts.into_iter().enumerate().map(|(n, part)| {
            let lead = if n > 0 { " · " } else { "" };
            if n == 0 && unnamed || n == 0 && row.incoming() {
                ui::text(
                    div().min_w_0().font_family(t.font.mono.clone()),
                    &t.text.key,
                )
                .child(format!("{lead}{part}"))
            } else {
                div().min_w_0().child(format!("{lead}{part}"))
            }
        }));
        // The mark follows a name as it is typed.
        let mark = match renaming {
            Some(_) => {
                live::peer_mark(Some(self.rename_input.read(cx).value()), t.size.access_mark)
            }
            None => live::peer_mark(name, t.size.access_mark),
        };
        let mark = if ended {
            mark.text_color(c.muted)
        } else {
            mark
        };
        let selection = row.selection.clone();
        let menu = Menu::Row(row.selection.clone());
        let open = self.menu == menu;
        let more = ui::interaction_icon_button(
            SharedString::from(format!("{id}-more")),
            "ellipsis",
            "More for this connection",
        )
        .on_click(cx.listener(move |pane, _, window, cx| {
            cx.stop_propagation();
            pane.toggle_menu(menu.clone(), window, cx);
        }));
        let more = if on || open {
            more
        } else {
            more.invisible()
                .group_hover(group.clone(), |style| style.visible())
        };
        let chevron = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(ui::icon("chevron-right", t.size.icon, c.faint))
            .when(!(on || open), |el| {
                el.group_hover(group.clone(), |style| style.invisible())
            })
            .when(on || open, |el| el.invisible());
        let slot = div()
            .relative()
            .flex_shrink_0()
            .size(px(t.size.icon_button))
            .child(chevron)
            .child(more)
            .when(open, |el| {
                el.child(
                    gpui::deferred(
                        self.connection_menu(row, can_send, cx)
                            .absolute()
                            .top(px(t.size.icon_button + t.space.s4))
                            .right_0(),
                    )
                    .with_priority(1),
                )
            });
        ui::text(
            div()
                .id(SharedString::from(id.clone()))
                .group(group)
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s10))
                .min_h(px(t.size.peer_row))
                .when(renaming.is_some(), |el| el.py(px(t.space.s8)))
                .px(px(t.space.s14))
                .cursor_pointer()
                .hover(|el| el.bg(colors().hover))
                .when(ruled, |el| {
                    el.border_t(px(t.size.hairline)).border_color(c.line)
                })
                .when(on && focused, |el| {
                    el.border(px(t.size.focus_ring)).border_color(c.focus)
                }),
            &t.text.row,
        )
        .on_click(
            cx.listener(move |pane, _, window, cx| pane.open_row(selection.clone(), window, cx)),
        )
        .child(mark)
        .child(match &renaming {
            Some(state) => {
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.rename_editor(state, row.display_name(), cx))
            }
            None => div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s6))
                        .min_w_0()
                        .child(
                            ui::text(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(if ended { c.text_2 } else { c.text }),
                                &t.text.row_selected,
                            )
                            .child(rules::display_name(name).to_owned()),
                        )
                        .when(self.saving_name(row), |el| {
                            el.child(ui::spinner(
                                SharedString::from(format!("{id}-saving")),
                                c.muted,
                            ))
                        }),
                )
                .child(meta),
        })
        .children(state_mark(&state(row), narrow))
        .child(slot)
    }

    /// A connection's menu, under a row's ⋯ or the header's More: what can
    /// be done with it, the closing choice last under a rule. From a row, a
    /// choice that asks first opens the row's page with the question.
    pub(super) fn connection_menu(&self, row: &Row, can_send: bool, cx: &Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let on_row = matches!(self.menu, Menu::Row(_));
        let prefix = if on_row { "row-menu" } else { "peer-more" };
        let item = |id: &str, icon: &str, label: &str| {
            ui::menu_item(
                SharedString::from(format!("{prefix}-{id}")),
                Some(ui::icon(icon, t.size.icon, c.muted)),
                label.to_owned(),
                None,
            )
            .focusable()
            .tab_stop(true)
            .focus_visible(|el| {
                el.border(px(tokens().size.focus_ring))
                    .border_color(colors().focus)
            })
        };
        let closing = |id: &str, icon: &str, label: &str| {
            ui::menu_item(
                SharedString::from(format!("{prefix}-{id}")),
                Some(ui::icon(icon, t.size.icon, c.attention_text)),
                label.to_owned(),
                None,
            )
            .focusable()
            .tab_stop(true)
            .focus_visible(|el| {
                el.border(px(tokens().size.focus_ring))
                    .border_color(colors().focus)
            })
            .text_color(c.attention_text)
            .when(!can_send, |el| el.opacity(0.35))
        };
        let peer_id = row.peer_id().to_owned();
        let copy_key = SharedString::from(format!("{prefix}-copy"));
        let copied = self.copied.as_ref() == Some(&copy_key);
        let copy = {
            let peer_id = peer_id.clone();
            item(
                "copy",
                if copied { "check" } else { "copy" },
                if copied {
                    "Copied"
                } else {
                    "Copy connection ID"
                },
            )
            .on_click(cx.listener(move |pane, _, window, cx| {
                cx.stop_propagation();
                pane.copy(copy_key.clone(), peer_id.clone(), cx);
                pane.keep_focus(&pane.menu_button().clone(), window, cx);
                pane.menu = Menu::None;
            }))
        };
        // A question opens on the row's page.
        let ask = move |pane: &mut Self,
                        selection: &Selection,
                        form: Form,
                        window: &mut Window,
                        cx: &mut Context<Self>| {
            if on_row {
                pane.open_row(selection.clone(), window, cx);
            }
            pane.show_form(form, window, cx);
        };
        let mut menu = self
            .menu_frame(cx)
            .child(ui::menu_subject(
                rules::display_name(self.name_of(row)).to_owned(),
                ui::mono(rules::fingerprint(row.peer_id())),
            ))
            .child(ui::menu_rule())
            .min_w(px(t.size.popover_min_width))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
        // The name turns into a field where it is: on the row, or in the
        // page's header.
        if row.renamable() {
            let rename = live::Rename::of(row);
            menu = menu.child(item("rename", "pencil", "Rename…").on_click(cx.listener(
                move |pane, _, window, cx| {
                    cx.stop_propagation();
                    let opener = pane.menu_button().clone();
                    pane.start_rename(rename.clone(), opener, window, cx);
                },
            )));
        }
        let selection = row.selection.clone();
        if row.incoming() {
            let open = selection.clone();
            let Selection::Request(request) = selection else {
                unreachable!("an incoming row is a request");
            };
            menu = menu
                .child(
                    item("open", "arrow-up-right", "Open request").on_click(cx.listener(
                        move |pane, _, window, cx| {
                            cx.stop_propagation();
                            pane.open_row(open.clone(), window, cx)
                        },
                    )),
                )
                .child(copy)
                .child(ui::menu_rule())
                .child(closing("decline", "x", "Decline").on_click(cx.listener(
                    move |pane, _, window, cx| {
                        cx.stop_propagation();
                        if can_send {
                            pane.menu = Menu::None;
                            pane.decide(Change::Answer(request.clone(), false, None), window, cx);
                        }
                    },
                )));
        } else if let Some(peer) = row.connected() {
            let generation = peer.connection.generation.clone();
            menu = menu.child(copy).child(ui::menu_rule()).child(
                closing("disconnect", "link-2-off", "Disconnect…").on_click(cx.listener(
                    move |pane, _, window, cx| {
                        cx.stop_propagation();
                        if can_send {
                            ask(
                                pane,
                                &selection,
                                Form::Disconnect(generation.clone()),
                                window,
                                cx,
                            );
                        }
                    },
                )),
            );
        } else if row.group == Group::Waiting {
            let Selection::Request(request) = selection.clone() else {
                unreachable!("a row waiting for them is a request");
            };
            menu = menu.child(copy).child(ui::menu_rule()).child(
                closing("withdraw", "x", "Withdraw request…").on_click(cx.listener(
                    move |pane, _, window, cx| {
                        cx.stop_propagation();
                        if can_send {
                            ask(
                                pane,
                                &selection,
                                Form::Withdraw(request.clone()),
                                window,
                                cx,
                            );
                        }
                    },
                )),
            );
        } else if row.group == Group::Ended {
            let removable = self
                .overview()
                .is_some_and(|o| live::removable(o, &selection));
            menu = menu
                .child(
                    item("again", "link-2", "Connect again…").on_click(cx.listener(
                        move |pane, _, window, cx| {
                            cx.stop_propagation();
                            pane.connect_again(&peer_id, window, cx)
                        },
                    )),
                )
                .child(copy)
                .when(removable, |menu| {
                    menu.child(ui::menu_rule()).child(
                        closing("remove", "x", "Remove from list…").on_click(cx.listener(
                            move |pane, _, window, cx| {
                                cx.stop_propagation();
                                if can_send {
                                    ask(
                                        pane,
                                        &selection,
                                        Form::Remove(selection.clone()),
                                        window,
                                        cx,
                                    );
                                }
                            },
                        )),
                    )
                });
        } else {
            menu = menu.child(copy);
        }
        menu
    }
}

/// A group's label above its card: Needs you leads with a dot.
fn group_label(group: Group, count: usize) -> Div {
    let (t, c) = (tokens(), colors());
    ui::group_label(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .text_color(c.text_2)
            .font_weight(t.text.row_selected.weight())
            .when(group == Group::NeedsYou, |el| el.child(ui::dot(c.accent)))
            .child(group.label()),
        count.to_string(),
    )
}

/// A row's state at its right: a tag, a count, or the gates; narrow, the
/// gates give way.
fn state_mark(state: &State, narrow: bool) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    Some(match state {
        State::Tag(label, badge) => ui::tag(
            label.clone(),
            match badge {
                Badge::Waiting => ui::Tone::Tag,
                Badge::Quiet => ui::Tone::Quiet,
                Badge::Failed => ui::Tone::Attention,
            },
        ),
        State::Count(n) => peers::badge(&format!("{n} to review"), Badge::Waiting),
        State::Gates(..) if narrow => return None,
        State::Gates(incoming, outgoing) => {
            let word = |policy: &Policy| match policy {
                Policy::Review => "Review",
                Policy::Auto => "Auto",
                Policy::Unknown => "?",
            };
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s4))
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(ui::icon("arrow-down-left", t.size.glance_icon, c.muted))
            .child(word(incoming))
            .child(div().ml(px(t.space.s6)).child(ui::icon(
                "arrow-up-right",
                t.size.glance_icon,
                c.muted,
            )))
            .child(word(outgoing))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn invitation(
        id: &str,
        state: &str,
        direction: Direction,
        name: Option<&str>,
    ) -> api::Invitation {
        api::Invitation {
            request_id: id.into(),
            peer_id: format!("v1:{id:0>64}"),
            display_name: name.map(str::to_owned),
            direction,
            expires_at: "2026-12-16T12:00:00Z".into(),
            state: state.into(),
            ended: None,
            generation: None,
            requested_at: None,
            answered_at: None,
            delivery: None,
            local_name: None,
        }
    }

    fn peer(generation: &str, name: Option<&str>, state: &str) -> api::Peer {
        api::Peer {
            connection: api::Generation {
                peer_id: format!("v1:{generation:0>64}"),
                generation: generation.into(),
            },
            display_name: name.map(str::to_owned),
            state: state.into(),
            gates: api::Gates {
                incoming: Policy::Review,
                outgoing: Policy::Auto,
            },
            revocation_failure: None,
            disconnect_reason: None,
            last_message_at: None,
            ended_at: None,
            ended_by: None,
            local_name: None,
        }
    }

    #[test]
    fn rows_group_in_fixed_order_and_say_each_state() {
        let overview = api::Overview {
            local_id: format!("v1:{}", "0".repeat(64)),
            connections: vec![
                peer("a1", Some("Ops"), "connected"),
                peer("b2", Some("Harbor"), "connected"),
                peer("c3", Some("Old"), "revocation_pending"),
            ],
            invitations: vec![
                invitation("out", "pending", Direction::Outgoing, Some("Cool")),
                invitation("in", "pending", Direction::Incoming, None),
                invitation("dec", "declined", Direction::Outgoing, Some("Staging")),
                invitation("acc", "accepted", Direction::Incoming, Some("Gone")),
            ],
            pending_reviews: 2,
            pending_share_reviews: 0,
            relay: None,
        };
        let summary = Summary::with_counts(overview, HashMap::from([("b2".to_owned(), 2)]));
        let rows = rows(&summary);
        let names: Vec<_> = rows
            .iter()
            .map(|r| (r.group, rules::display_name(r.name())))
            .collect();
        assert_eq!(
            names,
            [
                (Group::NeedsYou, "Unnamed profile"),
                (Group::NeedsYou, "Harbor"),
                (Group::Connected, "Ops"),
                (Group::Waiting, "Cool"),
                (Group::Ended, "Staging"),
                (Group::Ended, "Old"),
            ]
        );
        let states: Vec<_> = rows.iter().map(state).collect();
        assert_eq!(
            states[0],
            State::Tag("Wants to connect".into(), Badge::Waiting)
        );
        assert_eq!(states[1], State::Count(2));
        assert_eq!(states[2], State::Gates(Policy::Review, Policy::Auto));
        assert_eq!(states[3], State::Tag("Pending".into(), Badge::Quiet));
        assert_eq!(states[4], State::Tag("Declined".into(), Badge::Failed));
        assert_eq!(states[5], State::Tag("Stopped".into(), Badge::Quiet));

        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let fingerprint = rules::fingerprint(rows[0].peer_id());
        assert_eq!(meta(&rows[0], today), [fingerprint]);
        assert_eq!(meta(&rows[2], today), ["Connected"]);
        assert_eq!(
            meta(&rows[3], today),
            ["Waiting for them · expires in 6 days"]
        );
        assert_eq!(meta(&rows[4], today), ["They declined your request"]);
        assert_eq!(meta(&rows[5], today), ["You disconnected"]);

        // The filter keeps what needs the person and matches a name.
        assert!(shown(&rows[1], true, ""));
        assert!(!shown(&rows[2], true, ""));
        assert!(shown(&rows[2], false, "ops"));
        assert!(!shown(&rows[3], false, "ops"));
    }

    #[test]
    fn rows_say_when_things_happened_and_who_ended_a_connection() {
        use chrono::TimeZone;
        // Thursday 10 December 2026, local time.
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let at = |day, h, m| {
            let local = chrono::NaiveDate::from_ymd_opt(2026, 12, day)
                .unwrap()
                .and_hms_opt(h, m, 0)
                .unwrap();
            Some(
                chrono::Local
                    .from_local_datetime(&local)
                    .unwrap()
                    .to_rfc3339(),
            )
        };
        let mut asked = invitation("in", "pending", Direction::Incoming, None);
        asked.requested_at = at(10, 10, 2);
        let mut sent = invitation("out", "pending", Direction::Outgoing, Some("Cool"));
        sent.requested_at = at(10, 1, 26);
        let mut declined = invitation("dec", "declined", Direction::Outgoing, Some("Staging"));
        declined.answered_at = at(8, 9, 0);
        let mut talking = peer("a1", Some("Ops"), "connected");
        talking.last_message_at = at(10, 10, 15);
        let mut left = peer("b2", Some("Old"), "disconnected");
        (left.ended_at, left.ended_by) = (at(3, 12, 0), Some(api::EndedBy::Peer));
        let mut mine = peer("c3", Some("Mine"), "disconnected");
        (mine.ended_at, mine.ended_by) = (at(3, 12, 0), Some(api::EndedBy::Local));
        let overview = api::Overview {
            local_id: format!("v1:{}", "0".repeat(64)),
            connections: vec![talking, left, mine],
            invitations: vec![asked, sent, declined],
            pending_reviews: 0,
            pending_share_reviews: 0,
            relay: None,
        };
        let summary = Summary::with_counts(overview, HashMap::new());
        let said: Vec<_> = rows(&summary)
            .iter()
            .map(|row| meta(row, today).join(" · "))
            .collect();
        let fingerprint = rules::fingerprint(&format!("v1:{:0>64}", "in"));
        assert_eq!(
            said,
            [
                format!("{fingerprint} · asked today 10:02"),
                "Connected · last message 10:15".into(),
                "Request sent today 01:26 · expires in 6 days".into(),
                "They declined your request · Tuesday".into(),
                "They disconnected · 3 December".into(),
                "You disconnected · 3 December".into(),
            ]
        );
    }

    #[test]
    fn ended_requests_from_peer_actions_distinguish_lapsed_refused_and_superseded() {
        use api::RequestEndReason as Reason;
        let actions: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/peers/fixtures/peer-actions.json"
        ))
        .expect("peer-actions fixture");
        let load = |key: &str, id: &str| {
            let mut r: api::Invitation = serde_json::from_value(actions[key].clone()).expect(key);
            r.request_id = id.into();
            r
        };
        let with = |base: &api::Invitation, id: &str, reason: Option<Reason>| {
            let mut r = base.clone();
            r.request_id = id.into();
            r.ended = reason.map(|reason| api::RequestEnded { reason, code: None });
            r
        };
        let lapsed = load("requester_after_expiry", "lapsed");
        let refused = load("requester_after_refusal", "refused");
        let superseded = load("requester_superseded", "superseded");
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let expires = rules::when(&lapsed.expires_at, today).expect("fixture expires_at");

        let summary = Summary::with_counts(
            api::Overview {
                local_id: format!("v1:{}", "0".repeat(64)),
                connections: Vec::new(),
                invitations: vec![
                    with(&lapsed, "legacy", None),
                    with(&lapsed, "unknown", Some(Reason::Unknown)),
                    lapsed,
                    refused,
                    superseded,
                ],
                pending_reviews: 0,
                pending_share_reviews: 0,
                relay: None,
            },
            HashMap::new(),
        );
        let (list_rows, entries) = (rows(&summary), peers::entries(&summary));
        let check = |id: &str, tag: &str, badge, text: &str| {
            let sel = Selection::Request(id.into());
            let timed = tag == "Expired";
            let row = list_rows.iter().find(|r| r.selection == sel).expect(id);
            assert_eq!(state(row), State::Tag(tag.into(), badge), "{id}");
            let line = meta(row, today).join(" · ");
            assert!(line.contains(text), "{id}: {line}");
            assert_eq!(line.contains(&expires), timed, "{id}: {line}");
            assert_eq!(line.contains("Expired"), timed, "{id}: {line}");
            let entry = entries.iter().find(|e| e.selection == sel).expect(id);
            assert_eq!(entry.badge, Some((tag.to_lowercase(), badge)), "{id}");
        };
        check("lapsed", "Expired", Badge::Quiet, "Expired");
        check("legacy", "Expired", Badge::Quiet, "Expired");
        check(
            "refused",
            "Refused",
            Badge::Failed,
            "Refused: too large to deliver",
        );
        check(
            "superseded",
            "Replaced",
            Badge::Quiet,
            "Replaced by another request",
        );
        check("unknown", "Ended", Badge::Quiet, "Ended");
    }
}
