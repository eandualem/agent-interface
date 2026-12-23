//! One connection's or request's page: the bar back to the list, its
//! header, then what it holds: a request's steps, the request to answer, or
//! the thread of messages and shares.
use super::super::list::{self, Record, Row, State};
use super::render::{
    ThreadItem, ends_disconnected, ends_with, event, event_line, thread, with_shares,
};
use super::*;
use crate::desktop::components::Scrolling as _;

/// One step of a request: its mark, title, time and second line.
struct StepLine {
    step: ui::Step,
    title: String,
    time: String,
    line: String,
    /// The second line says what was refused.
    refused: bool,
}

/// A question asked before a closing change.
struct Question {
    title: String,
    body: &'static str,
    /// The Danger answer, which makes `change`.
    confirm: &'static str,
    /// The quiet answer, which keeps things as they are.
    quiet: &'static str,
    change: Change,
}

impl Pane {
    /// The page for the row selected.
    pub(super) fn detail_page(
        &self,
        s: &Snapshot,
        actions: bool,
        can_send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let page = div().flex_1().min_h_0().min_w_0().flex().flex_col();
        let rows = list::rows(&s.summary);
        let row = rows
            .iter()
            .find(|row| Some(&row.selection) == s.selection.as_ref());
        let (Some(row), true) = (row, self.live.selected == s.selection) else {
            // A read that fails keeps the way back in reach.
            return page
                .child(self.connection_bar(&s.summary, cx))
                .child(ui::empty_state(
                    ui::empty_tile("link-2", c.selected, c.muted),
                    "Reading connection…",
                    "",
                ));
        };
        let page = page
            .child(self.connection_bar(&s.summary, cx))
            .child(self.connection_header(row, actions, cx));
        let notice = self.notice_bar(s, cx);
        match row.record {
            Record::Connection(peer, _) => {
                // The question stays in view above the thread, which opens
                // at its newest message.
                let question = match &self.live.form {
                    Some(Form::Disconnect(generation)) if peer.state == "connected" => {
                        let name = rules::display_name(peer.name());
                        Some(self.question_atop(
                            Question {
                                title: format!("Disconnect from {name}?"),
                                body: "Delivery stops here at once; the other profile confirms when it next connects. The messages already here stay readable.",
                                confirm: "Disconnect",
                                quiet: "Stay connected",
                                change: Change::Disconnect(generation.clone()),
                            },
                            can_send,
                            cx,
                        ))
                    }
                    Some(Form::Remove(selection)) if selection == &row.selection => {
                        Some(self.question_atop(remove_question(row), can_send, cx))
                    }
                    _ => None,
                };
                // So does how a connection ended.
                let ended = ending(peer, rules::display_name(peer.name())).map(|(title, line)| {
                    let again = relay_forgot(peer).then(|| {
                        let peer_id = peer.connection.peer_id.clone();
                        self.live_button(
                            "connect-again",
                            "Connect again…",
                            ui::Button::Secondary,
                            cx,
                            move |pane, window, cx| pane.connect_again(&peer_id, window, cx),
                        )
                    });
                    div()
                        .flex_shrink_0()
                        .px(px(self.column_margin()))
                        .pt(px(t.space.s16))
                        .child(ui::callout(
                            ui::Callout::Attention,
                            Some(title),
                            div()
                                .flex()
                                .flex_col()
                                .items_start()
                                .gap(px(t.space.s10))
                                .child(line)
                                .children(again),
                        ))
                });
                page.children(question)
                    .children(ended)
                    .child(self.connection_body(s, peer, notice, actions, window, cx))
            }
            Record::Request(r) => {
                let scroll = self.list_scroll(
                    SharedString::from(format!("request-scroll-{}", r.request_id)),
                    window,
                    cx,
                );
                let body = self.request_body(r, actions, can_send, &scroll, window, cx);
                let question = match &self.live.form {
                    Some(Form::Withdraw(request)) if request == &r.request_id => {
                        let name = rules::display_name(r.name());
                        Some(self.question_atop(
                            Question {
                                title: format!("Withdraw the request to {name}?"),
                                body: "They can no longer accept it. Nothing is kept on either side, and you can send a new one later.",
                                confirm: "Withdraw request",
                                quiet: "Keep waiting",
                                change: Change::Withdraw(request.clone()),
                            },
                            can_send,
                            cx,
                        ))
                    }
                    Some(Form::Remove(selection)) if selection == &row.selection => {
                        Some(self.question_atop(remove_question(row), can_send, cx))
                    }
                    _ => None,
                };
                page.children(question).child(
                    div()
                        .id("request")
                        .flex_1()
                        .min_h_0()
                        .scrolls_y()
                        .track_scroll(&scroll)
                        .px(px(self.column_margin()))
                        .py(px(t.space.s20))
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s16))
                        .children(notice)
                        .child(body),
                )
            }
        }
    }

    /// The side margin that keeps a page's content on the list's column.
    fn column_margin(&self) -> f32 {
        let t = tokens();
        let least = if self.width == peers::Width::Narrow {
            t.space.s14
        } else {
            t.space.s20
        };
        ((self.pane_width - t.size.grouped_width) / 2.0).max(least)
    }

    /// The row above a page: back to the list, where the page stands in its
    /// group, and the keys that step through the list.
    fn connection_bar(&self, summary: &Summary, cx: &Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let narrow = self.width == peers::Width::Narrow;
        let place = self.place_in_group(summary).map(|(group, at, of)| {
            if narrow {
                format!("{at} of {of}")
            } else {
                format!("{} · {at} of {of}", group.label())
            }
        });
        let key = |id: &'static str, cap: &'static str, by: isize| {
            div()
                .id(id)
                .cursor_pointer()
                .child(ui::keycap(cap))
                .on_click(cx.listener(move |pane, _, _, cx| pane.step(by, cx)))
        };
        ui::grouped_strip(
            ui::view_toolbar()
                .child(
                    ring(ui::back_button("connections-back", "Connections"))
                        .focusable()
                        .tab_stop(true)
                        .on_click(cx.listener(|pane, _, window, cx| pane.back_to_list(window, cx))),
                )
                .children(place.map(|place| {
                    ui::text(
                        div().min_w_0().overflow_hidden().text_ellipsis(),
                        &t.text.status,
                    )
                    .text_color(c.muted)
                    .child(place)
                }))
                .child(div().flex_1())
                .child(key("previous-connection", "[", -1))
                .child(key("next-connection", "]", 1))
                .when(!narrow, |el| {
                    el.child(
                        ui::text(div().text_color(c.muted), &t.text.meta).child("previous, next"),
                    )
                }),
        )
    }

    /// A page's header: mark, name, state and fingerprint, then the gates
    /// and More for a connection, or Connect again for one that ended.
    fn connection_header(&self, row: &Row, actions: bool, cx: &Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let narrow = self.width == peers::Width::Narrow;
        let fit = self.header_fit();
        let name = self.name_of(row);
        let renaming = self.renaming_at(&row.selection).cloned();
        let peer_id = row.peer_id().to_owned();
        let tag = match (row.record, list::state(row)) {
            (_, State::Tag(label, badge)) => ui::tag(
                label,
                match badge {
                    peers::Badge::Waiting => ui::Tone::Tag,
                    peers::Badge::Quiet => ui::Tone::Quiet,
                    peers::Badge::Failed => ui::Tone::Attention,
                },
            ),
            (Record::Connection(p, _), _) if p.state != "connected" => {
                ui::tag(link_status(p), ui::Tone::Quiet)
            }
            _ => ui::tag("Connected", ui::Tone::Done),
        };
        let connected = matches!(row.record, Record::Connection(p, _) if p.state == "connected");
        let copied = self.copied.as_deref() == Some("copy-peer-id");
        let copy = || {
            let id = peer_id.clone();
            ui::interaction_icon_button(
                "copy-peer-id",
                if copied { "check" } else { "copy" },
                "Copy connection ID",
            )
            .tab_stop(true)
            .on_click(cx.listener(move |p, _, _, cx| p.copy("copy-peer-id".into(), id.clone(), cx)))
        };
        // A double-click on the name renames it.
        let rename = row.renamable().then(|| Rename::of(row));
        let named = div()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .min_w_0()
            .child(
                ui::text(
                    div()
                        .id("connection-name")
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c.text),
                    &t.text.workspace,
                )
                .when_some(rename, |el, rename| {
                    el.on_click(
                        cx.listener(move |pane, event: &gpui::ClickEvent, window, cx| {
                            if event.click_count() == 2 {
                                let opener = pane.root_focus.clone();
                                pane.start_rename(rename.clone(), opener, window, cx);
                            }
                        }),
                    )
                })
                .child(rules::display_name(name).to_owned()),
            )
            .when(self.saving_name(row), |el| {
                el.child(ui::spinner("connection-name-saving", c.muted))
            })
            // Folded gates take the Connected tag's place.
            .when(!(connected && fit.gates == peers::Gates::Folded), |el| {
                el.child(tag)
            });
        let fingerprint = fit.fingerprint.then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s4))
                .child(
                    ui::text(div().font_family(t.font.mono.clone()), &t.text.key)
                        .text_color(c.muted)
                        .child(rules::fingerprint(&peer_id)),
                )
                .child(copy())
        });
        let questioned = matches!(
            self.live.form,
            Some(Form::Disconnect(_) | Form::Withdraw(_) | Form::Remove(_))
        );
        let waiting = row.group == list::Group::Waiting;
        let controls = match row.record {
            _ if questioned => None,
            Record::Connection(peer, _) if peer.state == "connected" => Some(
                self.peer_controls(peer, actions, cx)
                    .child(self.more_button(row, actions, cx)),
            ),
            // Narrow, a sent request's buttons move into More.
            Record::Request(_) if waiting && !fit.fingerprint => {
                Some(div().child(self.more_button(row, actions, cx)))
            }
            Record::Request(r) if waiting => {
                let request = r.request_id.clone();
                let rename = Rename::of(row);
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        // Renaming sends nothing a review waits on, so it
                        // works while sending is paused.
                        .child(
                            self.live_button(
                                "header-rename",
                                "Rename",
                                ui::Button::Secondary,
                                cx,
                                move |pane, window, cx| {
                                    let opener = pane.rename_focus.clone();
                                    pane.start_rename(rename.clone(), opener, window, cx);
                                },
                            )
                            .track_focus(&self.rename_focus),
                        )
                        .child(
                            self.live_control(
                                ui::button_if(
                                    actions,
                                    "header-withdraw",
                                    "Withdraw request",
                                    ui::Button::Secondary,
                                ),
                                cx,
                                move |pane, window, cx| {
                                    if actions {
                                        pane.show_form(Form::Withdraw(request.clone()), window, cx)
                                    }
                                },
                            )
                            .track_focus(&self.withdraw_focus)
                            .when(!actions, |el| el.opacity(0.35)),
                        ),
                )
            }
            Record::Connection(peer, _) if peer.state != "connected" => {
                let again = peer_id.clone();
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        // An ending the callout explains offers Connect
                        // again there.
                        .when(!relay_forgot(peer), |el| {
                            el.child(self.live_button(
                                "header-connect-again",
                                "Connect again…",
                                ui::Button::Secondary,
                                cx,
                                move |pane, window, cx| pane.connect_again(&again, window, cx),
                            ))
                        })
                        .children(self.remove_button(&row.selection, actions, cx)),
                )
            }
            _ => None,
        };
        ui::grouped_strip(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s10))
                .min_h(px(if narrow {
                    t.size.peer_header
                } else {
                    t.size.access_header
                }))
                .when(renaming.is_some(), |el| el.py(px(t.space.s8)))
                .border_b(px(t.size.hairline))
                .border_color(c.line)
                .whitespace_nowrap()
                // The mark follows a name as it is typed.
                .child(match renaming {
                    Some(_) => peer_mark(
                        Some(self.rename_input.read(cx).value()),
                        t.size.access_mark_large,
                    ),
                    None => peer_mark(name, t.size.access_mark_large),
                })
                .child(match &renaming {
                    Some(state) => div().flex_1().min_w_0().child(self.rename_editor(
                        state,
                        row.display_name(),
                        cx,
                    )),
                    None => div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(named)
                        .children(fingerprint),
                })
                // Narrow, a connection's ID moves into More; a page without
                // More keeps the copy button.
                .when(!fit.fingerprint && !connected && !waiting, |el| {
                    el.child(copy())
                })
                .children(controls.map(|controls| controls.flex_shrink_0())),
        )
    }

    /// The header's More: a connection's menu, opened under it.
    fn more_button(&self, row: &Row, actions: bool, cx: &Context<Self>) -> Div {
        let t = tokens();
        let mut more = div().relative().ml(px(t.space.s4)).child(
            ui::interaction_icon_button("peer-more", "ellipsis", "More for this connection")
                .track_focus(&self.more_focus)
                .on_click(cx.listener(|p, _, w, cx| p.toggle_menu(Menu::More, w, cx))),
        );
        // The menu stays drawn while a read or change is in flight, with its
        // closing choice waiting for it, so it never opens later by itself.
        if self.menu == Menu::More {
            more = more.child(
                gpui::deferred(
                    self.connection_menu(row, actions, cx)
                        .absolute()
                        .top(px(t.size.icon_button + t.space.s4))
                        .right_0(),
                )
                .with_priority(1),
            );
        }
        more
    }

    /// One notice atop a page's column: an action's result, or a decision
    /// whose reply was lost, with what can be done about it.
    pub(super) fn notice_bar(&self, s: &Snapshot, cx: &Context<Self>) -> Option<Div> {
        if self.preview.is_some() {
            return None;
        }
        let dismiss_notice = self.live_button(
            "dismiss-notice",
            "Dismiss",
            ui::Button::Secondary,
            cx,
            |p, w, cx| {
                p.keep_focus(&p.entry.clone(), w, cx);
                p.live.notice = None;
                cx.notify();
            },
        );
        let dismiss_retry = || {
            self.live_button(
                "dismiss-retry",
                "Dismiss",
                ui::Button::Secondary,
                cx,
                |p, w, cx| {
                    p.keep_focus(&p.entry.clone(), w, cx);
                    p.dismiss_retry(cx);
                },
            )
        };
        if let Some(notice) = &self.live.notice {
            return Some(notice_frame(&notice.text, notice.calm).child(dismiss_notice));
        }
        let pending = self.live.retry.as_ref()?;
        let error = pending.error.as_ref()?;
        // A lost request is offered again in the connect popover while it is
        // open, and a lost decision on a card shown, on that card.
        if on_card(&pending.action, s, self.live.selected.as_ref()) {
            return None;
        }
        if let Change::Invite(id, name) = &pending.action {
            if self.connecting() {
                return None;
            }
            let mut notice = notice_frame(&format!("The request wasn’t sent. {error}"), false);
            if self.live.stream_ok && !self.live.sending {
                let (id, name) = (id.clone(), name.clone());
                notice = notice.child(self.live_button(
                    "retry-request",
                    "Try again",
                    ui::Button::Secondary,
                    cx,
                    move |p, w, cx| {
                        p.connect_again(&id, w, cx);
                        // The form opens empty; the name sent stays for a refusal's retry.
                        if let Some(name) = &name {
                            p.name_input
                                .update(cx, |field, cx| field.set_value(name, cx));
                        }
                        p.send_live(cx)
                    },
                ));
            }
            return Some(notice.when(!self.live.sending, |el| el.child(dismiss_retry())));
        }
        let blocked_revise = self.revise_replay_block(pending);
        let mut notice = notice_frame(blocked_revise.as_deref().unwrap_or(error), false);
        if pending.action.belongs_to(self.live.selected.as_ref()) {
            if blocked_revise.is_some() {
                if !self.live.sending {
                    notice = notice.child(self.live_button(
                        "check-history-banner",
                        "Check history",
                        ui::Button::Secondary,
                        cx,
                        |p, w, cx| {
                            p.keep_focus(&p.entry.clone(), w, cx);
                            p.check_revise_history(cx);
                        },
                    ));
                }
            } else if self.live.stream_ok && !self.live.sending {
                notice = notice.child(self.live_button(
                    "retry-action",
                    "Retry action",
                    ui::Button::Secondary,
                    cx,
                    |p, w, cx| {
                        p.keep_focus(&p.entry.clone(), w, cx);
                        p.send_live(cx)
                    },
                ));
            }
        } else if let Some(target) = pending.action.target(&s.summary.overview) {
            notice = notice.child(self.live_button(
                "retry-target",
                "Show target",
                ui::Button::Secondary,
                cx,
                move |p, w, cx| {
                    p.keep_focus(&p.root_focus.clone(), w, cx);
                    p.pick(Some(target.clone()), cx)
                },
            ));
        }
        // While the retry is in flight, giving up on it would lose its answer.
        Some(notice.when(!self.live.sending, |el| el.child(dismiss_retry())))
    }

    /// What a request's page holds: the request to answer, or where one
    /// this profile sent stands.
    fn request_body(
        &self,
        r: &api::Invitation,
        actions: bool,
        can_send: bool,
        scroll: &gpui::ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let narrow = self.width == peers::Width::Narrow;
        let profile = self.profile_name.as_deref().unwrap_or("this profile");
        let name = rules::display_name(r.name()).to_owned();
        if r.direction == Direction::Incoming && r.state == "pending" {
            return self.incoming_request(r, actions, profile, scroll, window, cx);
        }
        let today = chrono::Local::now().date_naive();
        let expiry = rules::expiry(&r.expires_at, today);
        let when = |stamp: Option<&str>| {
            stamp
                .and_then(|at| rules::when(at, today))
                .unwrap_or_default()
        };
        let sent_at = when(r.requested_at.as_deref());
        let answered_at = when(r.answered_at.as_deref());
        let named = r.name().is_some_and(|n| !n.trim().is_empty());
        let heading = |title: String, line: &str| {
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .child(ui::text(div().text_color(c.text), &t.text.empty_title).child(title))
                .child(ui::text(div().text_color(c.muted), &t.text.body).child(line.to_owned()))
        };
        let from = format!("From {profile}. They see it the next time they open Connections.");
        let sent = match rules::underway(r, chrono::Utc::now(), today) {
            Some(underway) => StepLine {
                // Coral only for a refusal; otherwise Agent Interface Core is at it.
                step: if underway.refused {
                    ui::Step::Waits
                } else {
                    ui::Step::Now
                },
                title: underway.words().into(),
                time: sent_at.clone(),
                line: if underway.sending {
                    from
                } else {
                    underway.line.clone()
                },
                refused: underway.refused,
            },
            None => StepLine {
                step: ui::Step::Done,
                title: "Request sent".into(),
                time: sent_at.clone(),
                line: from,
                refused: false,
            },
        };
        let peer_id = r.peer_id.clone();
        let (head, steps, after) = match (r.direction == Direction::Incoming, r.state.as_str()) {
            // Their request, ended: told from this side, and a new request
            // is only ever sent from the form.
            (true, ended @ ("declined" | "withdrawn" | "expired")) => {
                let (title, step, time, line, refused) = if ended == "expired" {
                    let e = expired_request(r, today);
                    (
                        e.title.to_owned(),
                        e.step_title,
                        e.step_time,
                        e.step_line,
                        e.refused,
                    )
                } else {
                    let (title, step) = match ended {
                        "declined" if named => {
                            (format!("You declined {name}'s request"), "Declined by you")
                        }
                        "declined" => ("You declined their request".to_owned(), "Declined by you"),
                        _ => (format!("{name} withdrew the request"), "Withdrawn by them"),
                    };
                    (title, step, answered_at.clone(), "", false)
                };
                (
                    heading(
                        title,
                        "Nothing was kept. You can ask to connect to them at any time.",
                    ),
                    vec![
                        StepLine {
                            step: ui::Step::Done,
                            title: if named {
                                format!("{name} asked to connect")
                            } else {
                                "They asked to connect".into()
                            },
                            time: sent_at.clone(),
                            line: format!("To {profile}."),
                            refused: false,
                        },
                        StepLine {
                            step: ui::Step::Dropped,
                            title: step.into(),
                            time,
                            line: line.into(),
                            refused,
                        },
                    ],
                    Some(self.live_button(
                        "request-connect-again",
                        "Connect again…",
                        ui::Button::Secondary,
                        cx,
                        move |pane, window, cx| pane.connect_again(&peer_id, window, cx),
                    )),
                )
            }
            (_, "pending") => {
                let (time, line) = match &expiry {
                    Some((_, when)) if narrow => (format!("expires {when}"), String::new()),
                    Some((date, when)) => (
                        "waiting on them".to_owned(),
                        format!("The request expires {date}, {when}."),
                    ),
                    None => ("waiting on them".to_owned(), String::new()),
                };
                (
                    heading(
                        format!("Waiting for {name} to accept"),
                        "No message flows until they accept. Both directions start on Review.",
                    ),
                    vec![
                        sent,
                        StepLine {
                            step: ui::Step::WaitsOnAgent,
                            title: if named {
                                format!("{name} accepts")
                            } else {
                                "They accept".into()
                            },
                            time,
                            line,
                            refused: false,
                        },
                        StepLine {
                            step: ui::Step::Ahead,
                            title: "Connected".into(),
                            time: String::new(),
                            line: "Each message then waits for your review.".into(),
                            refused: false,
                        },
                    ],
                    None,
                )
            }
            (_, "declined") => (
                heading(
                    format!("{name} declined the request"),
                    "Nothing was kept. Send a new request if they ask for one.",
                ),
                vec![
                    sent,
                    StepLine {
                        step: ui::Step::Dropped,
                        title: "Declined by them".into(),
                        time: answered_at.clone(),
                        line: String::new(),
                        refused: false,
                    },
                ],
                Some(self.live_button(
                    "request-connect-again",
                    "Connect again…",
                    ui::Button::Secondary,
                    cx,
                    move |pane, window, cx| pane.connect_again(&peer_id, window, cx),
                )),
            ),
            (_, "withdrawn") => (
                heading(
                    "You withdrew the request".into(),
                    "Nothing was kept on either side. You can send a new one at any time.",
                ),
                vec![
                    sent,
                    StepLine {
                        step: ui::Step::Dropped,
                        title: "Withdrawn by you".into(),
                        time: answered_at.clone(),
                        line: String::new(),
                        refused: false,
                    },
                ],
                Some(self.live_button(
                    "request-connect-again",
                    "Connect again…",
                    ui::Button::Secondary,
                    cx,
                    move |pane, window, cx| pane.connect_again(&peer_id, window, cx),
                )),
            ),
            (_, "expired") => {
                let ended = expired_request(r, today);
                (
                    heading(ended.title.to_owned(), ended.body),
                    vec![
                        sent,
                        StepLine {
                            step: ui::Step::Dropped,
                            title: ended.step_title.into(),
                            time: ended.step_time,
                            line: ended.step_line.into(),
                            refused: ended.refused,
                        },
                    ],
                    Some(
                        self.live_button(
                            "request-send-again",
                            "Send again",
                            ui::Button::Secondary,
                            cx,
                            move |pane, window, cx| {
                                pane.connect_again(&peer_id, window, cx);
                                pane.submit_live_form(window, cx);
                            },
                        )
                        .when(!can_send, |el| el.opacity(0.35)),
                    ),
                )
            }
            (_, state) => (
                heading(
                    format!("Request · {}", rules::sentence(&state.replace('_', " "))),
                    "",
                ),
                Vec::new(),
                None,
            ),
        };
        let copied = self.copied.as_deref() == Some("copy-request-id");
        let full = r.peer_id.clone();
        let copy = ui::interaction_icon_button(
            "copy-request-id",
            if copied { "check" } else { "copy" },
            "Copy connection ID",
        )
        .tab_stop(true)
        .on_click(
            cx.listener(move |p, _, _, cx| p.copy("copy-request-id".into(), full.clone(), cx)),
        );
        let copy = self.in_view(copy, None, scroll, window, cx);
        let mut facts = card()
            .flex_grow(1.0)
            .flex_basis(px(t.size.connection_facts));
        if r.state == "pending"
            && let Some(own) = r.local_name.as_deref()
        {
            facts = facts.child(ui::fact(
                "Name",
                div()
                    .flex()
                    .gap(px(t.space.s8))
                    .child(div().text_color(c.text).child(own.to_owned()))
                    .child(
                        ui::text(div().text_color(c.muted), &t.text.meta).child("only you see it"),
                    ),
            ));
        }
        facts = facts.child(ui::fact(
            "Their ID",
            div()
                .flex()
                .items_start()
                .gap(px(t.space.s4))
                .child(
                    ui::text(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(t.font.mono.clone())
                            .text_color(c.text),
                        &t.text.key,
                    )
                    .child(r.peer_id.clone()),
                )
                .child(copy),
        ));
        if !sent_at.is_empty() {
            facts = facts.child(ui::fact("Sent", rules::sentence(&sent_at)));
        }
        if r.state == "pending"
            && let Some((date, when)) = &expiry
        {
            facts = facts.child(ui::fact("Expires", format!("{date}, {when}")));
        }
        let after = after.map(|button| self.in_view(button, None, scroll, window, cx));
        let remove = self
            .remove_button(&Selection::Request(r.request_id.clone()), can_send, cx)
            .map(|button| self.in_view(button, Some(&self.remove_focus), scroll, window, cx));
        let withdraw_note = (r.state == "pending").then(|| {
            ui::text(div().text_color(c.muted), &t.text.meta).child(format!(
                "Changed your mind? Withdraw the request and {name} can no longer accept it. Nothing is kept."
            ))
        });
        let (lead, head) = if steps.is_empty() {
            (Some(head), None)
        } else {
            (None, Some(head))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s16))
            // The heading leads the steps it sums up, or stands alone.
            .children(lead)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap(px(t.space.s12))
                    .when(!steps.is_empty(), |el| {
                        el.child(
                            card()
                                .flex_grow(1.0)
                                .flex_basis(px(t.size.connection_steps))
                                .gap(px(t.space.s14))
                                .children(head)
                                .child(step_list(steps, narrow)),
                        )
                    })
                    .child(facts),
            )
            .when(after.is_some() || remove.is_some(), |el| {
                el.child(
                    div()
                        .flex()
                        .gap(px(t.space.s8))
                        .children(after)
                        .children(remove),
                )
            })
            .children(withdraw_note)
    }

    /// A request to this profile: who asks, the ID to check, and Accept or
    /// Decline.
    fn incoming_request(
        &self,
        r: &api::Invitation,
        actions: bool,
        profile: &str,
        scroll: &gpui::ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let meta =
            |text: &'static str| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let copied = self.copied.as_deref() == Some("copy-request-id");
        let full = r.peer_id.clone();
        let copy = ui::interaction_icon_button(
            "copy-request-id",
            if copied { "check" } else { "copy" },
            "Copy this connection ID",
        )
        .tab_stop(true)
        .on_click(
            cx.listener(move |p, _, _, cx| p.copy("copy-request-id".into(), full.clone(), cx)),
        );
        let copy = self.in_view(copy, None, scroll, window, cx);
        let mut card = div()
            .w_full()
            .max_w(px(t.size.request_card))
            .flex()
            .flex_col()
            .gap(px(t.space.s16))
            .p(px(t.space.s24))
            .rounded(px(t.radius.card))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s6))
                    .child(
                        ui::text(div().text_color(c.text), &t.text.empty_title)
                            .child(format!("A profile wants to connect to {profile}")),
                    )
                    .child(
                        div()
                            .text_color(c.muted)
                            .line_height(gpui::relative(1.5))
                            .child(format!(
                                "Accepting lets its agent send messages to this profile. Each one waits for your review before it reaches {LOCAL_AGENT}. Both directions start on Review, and you can disconnect at any time."
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s6))
                    .child(meta("Its connection ID. Check it matches the one they sent you."))
                    .child(
                        field_box(
                            ui::text(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(t.font.mono.clone())
                                    .text_color(c.text)
                                    .line_height(gpui::relative(1.5)),
                                &t.text.key,
                            )
                            .child(r.peer_id.clone()),
                        )
                        .gap(px(t.space.s8))
                        .bg(c.field)
                        .child(copy),
                    ),
            );
        if actions {
            let (accept, decline) = (r.request_id.clone(), r.request_id.clone());
            let accept = self.live_button(
                "answer-true",
                "Accept",
                ui::Button::Primary,
                cx,
                move |p, w, cx| {
                    let name = p.typed_name(cx);
                    p.decide(Change::Answer(accept.clone(), true, name), w, cx)
                },
            );
            let accept = self.in_view(accept, None, scroll, window, cx);
            let decline = ring(ui::text_action("answer-false", "Decline"))
                .text_color(c.text_2)
                .h(px(t.size.button))
                .px(px(t.space.s10))
                .focusable()
                .tab_stop(true)
                .on_click(cx.listener(move |p, _, w, cx| {
                    p.decide(Change::Answer(decline.clone(), false, None), w, cx)
                }));
            let decline = self.in_view(decline, None, scroll, window, cx);
            card = card.child(self.name_box(scroll, window, cx)).child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s8))
                    .pt(px(t.space.s4))
                    .child(accept)
                    .child(decline)
                    .child(div().flex_1())
                    .child(meta("Declining tells them, and nothing is kept.")),
            );
        }
        div().child(card)
    }

    /// A question atop a page before a closing change: one or two
    /// sentences, the Danger answer that makes `change`, and the quiet one,
    /// which focus starts on and Escape gives.
    fn question_card(&self, question: Question, actions: bool, cx: &Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let Question {
            title,
            body,
            confirm,
            quiet,
            change,
        } = question;
        let stay = ring(ui::text_action("question-quiet", quiet))
            .text_color(c.text_2)
            .h(px(t.size.button))
            .px(px(t.space.s10))
            .focusable()
            .tab_stop(true)
            .track_focus(&self.confirm_focus)
            .on_click(cx.listener(|pane, _, window, cx| pane.cancel_form(window, cx)));
        div()
            .on_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    pane.cancel_form(window, cx);
                }
            }))
            .w_full()
            .max_w(px(t.size.request_card))
            .flex()
            .flex_shrink_0()
            .flex_col()
            .gap(px(t.space.s8))
            .px(px(t.space.s16))
            .py(px(t.space.s14))
            .rounded(px(t.radius.popover))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .child(ui::text(div().text_color(c.text), &t.text.row_selected).child(title))
            .child(ui::text(div().text_color(c.muted), &t.text.body).child(body))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s8))
                    .pt(px(t.space.s4))
                    .child(
                        self.live_control(
                            ui::button_if(actions, "live-confirm", confirm, ui::Button::Danger),
                            cx,
                            move |pane, window, cx| {
                                if actions {
                                    pane.decide(change.clone(), window, cx)
                                }
                            },
                        )
                        .when(!actions, |el| el.opacity(0.35)),
                    )
                    .child(stay)
                    .child(div().flex_1())
                    .child(ui::keycap("esc")),
            )
            .when(!actions, |el| {
                el.child(
                    ui::text(div().text_color(c.muted), &t.text.meta)
                        .child("Sending is paused until Agent Interface Core answers."),
                )
            })
    }

    /// Remove from list, on the page of what the owner can remove.
    fn remove_button(
        &self,
        selection: &Selection,
        actions: bool,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        if !self.overview().is_some_and(|o| removable(o, selection)) {
            return None;
        }
        let selection = selection.clone();
        Some(
            self.live_control(
                ui::button_if(
                    actions,
                    "remove-from-list",
                    "Remove from list",
                    ui::Button::Secondary,
                ),
                cx,
                move |pane, window, cx| {
                    if actions {
                        pane.show_form(Form::Remove(selection.clone()), window, cx)
                    }
                },
            )
            .track_focus(&self.remove_focus)
            .when(!actions, |el| el.opacity(0.35)),
        )
    }

    /// A question atop the column, at the page's margins.
    fn question_atop(&self, question: Question, actions: bool, cx: &Context<Self>) -> Div {
        div()
            .flex_shrink_0()
            .px(px(self.column_margin()))
            .pt(px(tokens().space.s16))
            .child(self.question_card(question, actions, cx))
    }

    /// A connection's thread on the column, with what its ending says.
    #[allow(clippy::too_many_arguments)]
    fn connection_body(
        &self,
        snapshot: &Snapshot,
        peer: &api::Peer,
        notice: Option<Div>,
        actions: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> crate::desktop::components::Scrolls {
        let (t, c) = (tokens(), colors());
        let name = rules::display_name(peer.name());
        let connected = peer.state == "connected";
        let mut body = div()
            .id("peer-history")
            .track_focus(&self.thread_focus)
            // A press in the thread lets the copy and select-all keys act
            // on its text.
            .capture_any_mouse_down(cx.listener(|pane, _, window, cx| {
                window.focus(&pane.thread_focus, cx);
            }))
            .on_action(cx.listener(|pane, _: &crate::desktop::Copy, _, cx| {
                pane.selection.borrow().copy(cx);
            }))
            .on_action(cx.listener(|pane, _: &crate::desktop::SelectAll, _, cx| {
                pane.selection.borrow_mut().select_all();
                cx.notify();
            }))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .scrolls_y()
            .track_scroll(&self.thread_scroll)
            .px(px(self.column_margin()))
            .py(px(t.space.s16))
            .flex()
            .flex_col()
            .gap(px(t.space.s12));
        // An open form stays usable while only a read is in flight: the
        // service checks each change, and the next read reconciles it.
        // The preview's records never wait on Agent Interface Core.
        let settled = self.preview.is_some()
            || self.live.stream_ok
                && !self.live.sending
                && self.live.status.is_none()
                && self.live.retry.is_none();
        let held = connected && settled;
        // Counts the thread's rows, to find the first waiting card.
        let mut rows = 0;
        if let Some(notice) = notice {
            rows += 1;
            body = body.child(notice);
        }
        let Some(history) = &snapshot.history else {
            return body;
        };
        if history.older.is_some() {
            rows += 1;
            let older = self.live_button(
                "older-history",
                "Older messages",
                ui::Button::Secondary,
                cx,
                // The button goes once the oldest page is in.
                |pane, window, cx| {
                    pane.keep_focus(&pane.thread_focus.clone(), window, cx);
                    pane.live_older(cx)
                },
            );
            let older = self.in_view(older, None, &self.thread_scroll, window, cx);
            body = body.child(div().flex().justify_center().child(older));
        }
        // A thread that no longer carries anything reads as past.
        let dim = |el: Div| {
            if connected {
                el
            } else {
                el.opacity(c.pane_dim)
            }
        };
        let now = Local::now();
        let mut day: Option<Local> = None;
        let mut waiting_at = None;
        for item in with_shares(thread(history), history, snapshot.shares.as_ref()) {
            let at = item.at();
            let line = match item {
                ThreadItem::Event(e) => match event_line(e, history) {
                    Some(line) => line,
                    None => continue,
                },
                ThreadItem::Message(m) if m.state == "revision_requested" => {
                    // A record without its event: the note is not known.
                    event(
                        "corner-down-left",
                        format!("You asked {} to revise its message", card::local_agent(m)),
                        String::new(),
                    )
                }
                ThreadItem::Message(m) => {
                    self.message_card(name, m, actions && connected, held, window, cx)
                }
                // A kept share stays, and can be deleted, after the
                // connection stops; only a connected one is reviewed.
                ThreadItem::Share(share) => {
                    self.share_card(name, share, actions, settled, connected, window, cx)
                }
            };
            let waits = match item {
                ThreadItem::Message(m) => m.state == "pending_review",
                ThreadItem::Share(share) => {
                    share.direction == Direction::Incoming
                        && share.state == api::ShareState::PendingReview
                }
                ThreadItem::Event(_) => false,
            };
            if let Some(at) = epoch(at).and_then(Local::at)
                && !day.is_some_and(|d| d.same_day(&at))
            {
                rows += 1;
                body = body.child(dim(ui::thread_divider(at.day_name(&now), false)));
                day = Some(at);
            }
            if waits && waiting_at.is_none() {
                waiting_at = Some(rows);
            }
            rows += 1;
            body = body.child(dim(line));
        }
        // A thread opens on its first message waiting for the person,
        // with its choices in view, else on its latest message.
        // The scroll measures the rows as last drawn, which may be another
        // page's, so it waits for one frame of this thread first.
        if self.scroll_on_open.get() {
            if self.scroll_waits.get() > 0 && self.thread_scroll.bounds().size.height > px(0.0) {
                self.scroll_on_open.set(false);
                match waiting_at {
                    Some(row) => self.thread_scroll.scroll_to_item(row),
                    None => self.thread_scroll.scroll_to_bottom(),
                }
            } else if self.scroll_waits.get() < 3 {
                // Three frames at most: a thread that never gets a
                // height is left where it is.
                self.scroll_waits.set(self.scroll_waits.get() + 1);
                self.redraw_next_frame(window, cx);
            } else {
                self.scroll_on_open.set(false);
            }
        }
        if history.items.is_empty() && connected {
            body = body.child(event(
                "message-square",
                "No messages yet".into(),
                String::new(),
            ));
            body = body.child(
                ui::text(div().w_full().text_center().text_color(c.muted), &t.text.meta).child(
                    format!(
                        "Your agents can now message {name}\u{2019}s. Each message waits here for your review, in both directions."
                    ),
                ),
            );
        } else if history.items.is_empty() && history.events.is_empty() {
            body = body.child(event("message-square", "No messages".into(), String::new()));
        }
        if peer.state == "revocation_pending" && peer.revocation_failure.is_none() {
            // The thread's own event already says it, with its time.
            if !ends_with(history, &EventKind::DisconnectRequested) {
                let happened = match peer.ended_at.as_deref() {
                    Some(at) => format!("{} · You disconnected", rules::clock(at)),
                    None => "You disconnected".into(),
                };
                body = body.child(event("link-2-off", happened, String::new()));
            }
            body = body.child(
                ui::text(
                    div().w_full().text_center().text_color(c.muted),
                    &t.text.meta,
                )
                .child(format!(
                    "Delivery stopped here. {name} confirms when it next connects."
                )),
            );
        } else if !connected && !ends_disconnected(history, peer) && ending(peer, name).is_none() {
            let happened = match peer.ended_at.as_deref() {
                Some(at) => format!("{} · {}", rules::clock(at), list::ended(peer)),
                None => list::ended(peer),
            };
            body = body.child(event("link-2-off", happened, String::new()));
        }
        body
    }
}

/// The question before taking `row` off the list.
fn remove_question(row: &Row) -> Question {
    Question {
        title: format!("Remove {} from the list?", rules::display_name(row.name())),
        body: match row.record {
            Record::Request(_) => {
                "Its row and the request go from this computer. Nothing changes for them."
            }
            Record::Connection(..) => {
                "Its row, messages and history go from this computer. Documents and Sheets you kept stay. Nothing changes for them."
            }
        },
        confirm: "Remove",
        quiet: "Keep",
        change: Change::Remove(row.selection.clone()),
    }
}

/// Copy for an `expired` request page, from `ended`.
struct ExpiredRequest {
    title: &'static str,
    /// Outgoing page subtitle; incoming ended requests keep their shared subtitle.
    body: &'static str,
    step_title: &'static str,
    step_time: String,
    step_line: &'static str,
    refused: bool,
}

fn expired_request(r: &api::Invitation, today: chrono::NaiveDate) -> ExpiredRequest {
    use api::RequestEndReason as Reason;
    let pick = |inc, out| {
        if r.direction == Direction::Incoming {
            inc
        } else {
            out
        }
    };
    let (title, body, step_title, step_time, step_line, refused) =
        match r.ended.as_ref().map(|e| (e.reason, e.code.as_deref())) {
            None | Some((Reason::Lapsed, _)) => (
                pick(
                    "Their request expired before you answered",
                    "The request expired before they answered",
                ),
                "Nothing was kept.",
                "Expired",
                rules::when(&r.expires_at, today).unwrap_or_default(),
                "",
                false,
            ),
            Some((Reason::Superseded, _)) => (
                pick(
                    "Their request was replaced by another",
                    "The request was replaced by another",
                ),
                "Nothing was kept from this request.",
                "Replaced",
                String::new(),
                "Another request between these profiles took its place.",
                false,
            ),
            Some((Reason::Refused, Some("payload_too_large"))) => (
                "The request was refused because it was too large",
                "It couldn\u{2019}t be delivered. Nothing was kept.",
                "Refused",
                String::new(),
                "The request was too large to deliver.",
                true,
            ),
            Some((Reason::Refused, _)) => (
                "The request was refused",
                "It couldn\u{2019}t be delivered. Nothing was kept.",
                "Refused",
                String::new(),
                "Delivery was permanently refused.",
                true,
            ),
            Some((Reason::Unknown, _)) => (
                pick("Their request ended", "The request ended"),
                "Nothing was kept.",
                "Ended",
                String::new(),
                "",
                false,
            ),
        };
    ExpiredRequest {
        title,
        body,
        step_title,
        step_time,
        step_line,
        refused,
    }
}

/// How a connection ended, when that needs the person's attention: the
/// callout's title and what it says.
fn ending(peer: &api::Peer, name: &str) -> Option<(&'static str, String)> {
    match peer.state.as_str() {
        "revocation_pending" => peer.revocation_failure.as_ref().map(|failure| {
            (
                "The disconnect didn\u{2019}t go through",
                format!(
                    "Agent Interface Core refused it ({}), so {name} may not learn of it.",
                    failure.code
                ),
            )
        }),
        "disconnected" => {
            let reason = peer.disconnect_reason.as_ref()?;
            // The service's own note names the relay, which this pane never
            // does; any other reason's note says what happened.
            let note = match reason.code {
                api::DisconnectCode::RelayForgot => String::new(),
                _ => format!("{} ", reason.note.trim()).trim_start().to_owned(),
            };
            Some((
                "This connection is no longer active",
                format!("{note}Nothing reconnects by itself. Send a new request to connect again."),
            ))
        }
        _ => None,
    }
}

/// A card on a request's page.
fn card() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s8))
        .p(px(t.space.s16))
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(c.line)
}

/// A column of steps, a rule joining their marks. Narrow, second lines go.
fn step_list(steps: Vec<StepLine>, narrow: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let last = steps.len().saturating_sub(1);
    div()
        .flex()
        .flex_col()
        .children(steps.into_iter().enumerate().map(|(i, step)| {
            let ahead = step.step == ui::Step::Ahead;
            div()
                .flex()
                .gap(px(t.space.s10))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .pt(px(t.space.s2))
                        .child(ui::step_dot(step.step))
                        .when(i < last, |el| {
                            el.child(
                                div()
                                    .flex_1()
                                    .w(px(1.5))
                                    .mt(px(t.space.s2))
                                    .bg(c.line_strong),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s2))
                        .when(i < last, |el| el.pb(px(t.space.s14)))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(t.space.s8))
                                .child(
                                    ui::text(
                                        div().flex_1().min_w_0().text_color(if ahead {
                                            c.text_2
                                        } else {
                                            c.text
                                        }),
                                        &t.text.row_selected,
                                    )
                                    .child(step.title),
                                )
                                .when(!step.time.is_empty(), |el| {
                                    el.child(
                                        ui::text(
                                            div().flex_shrink_0().text_color(c.muted),
                                            &t.text.meta,
                                        )
                                        .child(step.time),
                                    )
                                }),
                        )
                        .when(!narrow && !step.line.is_empty(), |el| {
                            el.child(
                                ui::text(
                                    div().text_color(if step.refused {
                                        c.attention_text
                                    } else {
                                        c.muted
                                    }),
                                    &t.text.meta,
                                )
                                .child(step.line),
                            )
                        }),
                )
        }))
}

/// A notice's frame atop a column: quiet for what happened as asked, the
/// attention tint for a refusal or a failure.
fn notice_frame(text: &str, calm: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .flex_wrap()
        .items_center()
        .gap(px(t.space.s8))
        .px(px(t.space.s12))
        .py(px(t.space.s8))
        .rounded(px(t.radius.slot))
        .bg(if calm { c.panel } else { c.attention_soft })
        .border(px(t.size.hairline))
        .border_color(if calm { c.line } else { c.attention_soft })
        .child(
            ui::text(
                div()
                    .flex_grow(1.0)
                    .flex_basis(px(t.size.empty_width / 2.0))
                    .min_w_0()
                    .text_color(if calm { c.text_2 } else { c.attention_text }),
                &t.text.meta,
            )
            .child(text.to_owned()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ending_never_names_the_relay() {
        let mut peer = api::Peer {
            connection: api::Generation {
                peer_id: format!("v1:{}", "a".repeat(64)),
                generation: "g1".into(),
            },
            display_name: Some("Northwind".into()),
            state: "disconnected".into(),
            gates: api::Gates {
                incoming: Policy::Review,
                outgoing: Policy::Review,
            },
            revocation_failure: None,
            disconnect_reason: Some(api::DisconnectReason {
                code: api::DisconnectCode::RelayForgot,
                note: "The relay no longer knows this connection.".into(),
            }),
            last_message_at: None,
            ended_at: None,
            ended_by: None,
            local_name: None,
        };
        let (title, line) = ending(&peer, "Northwind").unwrap();
        assert_eq!(title, "This connection is no longer active");
        assert_eq!(
            line,
            "Nothing reconnects by itself. Send a new request to connect again."
        );
        peer.state = "revocation_pending".into();
        peer.disconnect_reason = None;
        peer.revocation_failure = Some(api::RevocationFailure {
            code: "relay_denied".into(),
        });
        let (title, line) = ending(&peer, "Northwind").unwrap();
        assert_eq!(title, "The disconnect didn\u{2019}t go through");
        assert!(!line.to_lowercase().contains("the relay"));
    }

    #[test]
    fn expired_request_distinguishes_ended_reasons_from_peer_actions() {
        let actions: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../../roster/src/profiles/peers/fixtures/peer-actions.json"
        ))
        .expect("peer-actions fixture");
        let load = |key: &str| -> api::Invitation {
            serde_json::from_value(actions[key].clone()).expect(key)
        };
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let lapsed = load("requester_after_expiry");
        let expires = rules::when(&lapsed.expires_at, today).expect("fixture expires_at");
        let mut legacy = lapsed.clone();
        legacy.ended = None;
        let mut unknown = lapsed.clone();
        unknown.ended = Some(api::RequestEnded {
            reason: api::RequestEndReason::Unknown,
            code: None,
        });

        for (request, step, refused, time) in [
            (lapsed, "Expired", false, expires.as_str()),
            (legacy, "Expired", false, expires.as_str()),
            (load("requester_after_refusal"), "Refused", true, ""),
            (load("requester_superseded"), "Replaced", false, ""),
            (unknown, "Ended", false, ""),
        ] {
            let copy = expired_request(&request, today);
            assert_eq!(
                (copy.step_title, copy.refused, copy.step_time.as_str()),
                (step, refused, time)
            );
        }
    }
}
