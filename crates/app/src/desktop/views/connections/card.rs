//! One message in a thread: a card at about nine tenths of the column, the
//! sender's at its side, with a header, a Markdown body cut at four lines and a
//! line saying where it stands. A message waiting for review adds a strip
//! and the person's choices.
use super::live::{self, Change, DecisionKind, Form, ShareAction};
use super::rules::{self, Action, Tone};
use super::*;
use crate::desktop::components::Scrolling as _;
use crate::desktop::views::markdown;
use agent_interface_roster::profiles::peers as api;
use agent_interface_roster::views::decisions::Target;
use api::Direction;
use gpui::relative;

/// The local agent's name when Agent Interface Core does not give one: on records
/// written before it did, and for an incoming message not yet handed over.
pub(super) const LOCAL_AGENT: &str = "main";

/// The local agent that sent `m`, or that `m` was handed to.
pub(super) fn local_agent(m: &api::Message) -> &str {
    m.local_agent.as_deref().unwrap_or(LOCAL_AGENT)
}

impl Pane {
    /// `peer` is the connection's shown name; `actions` whether a decision
    /// can be sent now; `held` whether an open note or confirmation stays
    /// usable, which it does while only a read is in flight.
    pub(super) fn message_card(
        &self,
        peer: &str,
        m: &api::Message,
        actions: bool,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let local = local_agent(m);
        let outgoing = m.direction == Direction::Outgoing;
        let waiting = m.state == "pending_review";
        let key = m.message_id.clone();
        let (sender, recipient) = if outgoing {
            (local, peer)
        } else {
            (peer, local)
        };
        let meta =
            |text: String, color| ui::text(div().text_color(color), &t.text.meta).child(text);
        let name = |text: &str, agent: bool, color| {
            // A long name ends in an ellipsis before the time is pushed out.
            let el = div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(color)
                .child(text.to_owned());
            if agent {
                ui::text(el.font_family(t.font.mono.clone()), &t.text.status)
            } else {
                ui::text(el, &t.text.status)
            }
        };
        let names = |el: Div| {
            el.child(name(sender, outgoing, c.text))
                .child(ui::icon("arrow-right", t.size.icon - 2.0, c.muted))
                .child(name(recipient, !outgoing, c.text_2))
        };
        // Narrow, a waiting message's strip carries its sender line instead
        // of the note, which saves a row.
        let mut card = if waiting && self.width == peers::Width::Narrow {
            let line = names(div().flex().items_center().gap(px(t.space.s6)).min_w_0());
            self.card_frame(outgoing, waiting, Some(line))
        } else {
            let note = (waiting && outgoing).then(|| {
                ui::text(div().text_color(c.text_2), &t.text.meta)
                    .child("Nothing is sent until you pass it through.".to_owned())
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
            });
            self.card_frame(outgoing, waiting, note).child(
                names(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .pt(px(t.space.s10))
                        .px(px(t.space.s14))
                        .whitespace_nowrap()
                        .child(ui::conversation_avatar(sender, t.size.message_avatar, true)),
                )
                .children(rules::revision(m).map(|n| ui::pill(format!("revision {n}"))))
                .child(div().flex_1())
                .child(meta(rules::clock(&m.submitted_at), c.muted).flex_shrink_0()),
            )
        };
        let cut = rules::cut(&m.text);
        let open = self.expanded.contains(&key);
        let shown = match &cut {
            Some((start, _)) if !open => start.as_str(),
            _ => m.text.as_str(),
        };
        let look = markdown::Look {
            style: &t.text.row,
            color: c.text,
            line_height: 1.55,
            gap: t.space.s8,
            compact: true,
            quiet_head: false,
        };
        let collapsed = cut.is_some() && !open;
        let opens = key.clone();
        card = card.child(
            div()
                .id(SharedString::from(format!("body-{}", m.message_id)))
                .pt(px(t.space.s8))
                .px(px(t.space.s14))
                .min_w_0()
                .child(markdown::render_in(&markdown::authored(shown), &look, self, cx).min_w_0())
                // A click on the cut text opens it, as Show more does.
                .when(collapsed, |el| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.expanded.insert(opens.clone());
                            cx.notify();
                        }))
                }),
        );
        let toggle = cut.as_ref().map(|(_, more)| {
            let key = key.clone();
            let toggle = ui::text(
                div()
                    .id(SharedString::from(format!("cut-{}", m.message_id)))
                    .focus_visible(|el| {
                        el.border(px(tokens().size.focus_ring))
                            .border_color(colors().focus)
                    })
                    .flex_shrink_0()
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .text_color(c.accent_text)
                    .hover(|el| el.underline()),
                &t.text.meta,
            )
            .child(rules::cut_label(*more, open))
            .on_click(cx.listener(move |pane, _, _, cx| {
                if !pane.expanded.remove(&key) {
                    pane.expanded.insert(key.clone());
                }
                cx.notify();
            }));
            self.in_view(toggle, None, &self.thread_scroll, window, cx)
        });
        // Show more stands on its own line under the text, at its left.
        card = card.children(toggle.map(|toggle| {
            div()
                .flex()
                .pt(px(t.space.s6))
                .px(px(t.space.s14))
                .child(toggle)
        }));
        if waiting {
            return card.child(self.review_bar(peer, m, actions, held, window, cx));
        }
        let mut row = ui::message_meta()
            .pt(px(t.space.s8))
            .pb(px(t.space.s10))
            .px(px(t.space.s14))
            .flex_nowrap();
        row = state(row, rules::state_line(m, local));
        let copy = self.copy_text(format!("copy-{key}"), "Copy", m.text.clone(), cx);
        let copy = self.in_view(copy, None, &self.thread_scroll, window, cx);
        card.child(row.child(div().flex_1()).child(copy))
    }

    /// Under a waiting message: the decisions it offers, a confirmation, or
    /// the note that sends it back.
    fn review_bar(
        &self,
        peer: &str,
        m: &api::Message,
        actions: bool,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let local = local_agent(m);
        let scroll = self.thread_scroll.clone();
        let bar = card_bar(m.direction == Direction::Outgoing);
        let meta = |text: String| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let form = match &self.live.form {
            Some(Form::Decline(x)) if x.message_id == m.message_id => Some(true),
            Some(Form::Revise(x)) if x.message_id == m.message_id => Some(false),
            _ => None,
        };
        // A decision whose reply was lost is sent again from its own card.
        if let Some(lost) = self.lost_bar(&m.message_id, m.direction, window, cx) {
            return lost;
        }
        // An open note or confirmation stays while a read is in flight, so
        // typing is not lost; the choices themselves wait for the read.
        match form {
            Some(_) if !held => return div(),
            None if !actions => return div(),
            _ => {}
        }
        match form {
            Some(true) => {
                let decline = m.clone();
                let confirm = self.live_button(
                    "confirm-decline",
                    "Decline",
                    ui::Button::Danger,
                    cx,
                    move |p, w, cx| {
                        p.decide(
                            Change::Review(Box::new(decline.clone()), DecisionKind::Decline),
                            w,
                            cx,
                        )
                    },
                );
                let confirm = self.in_view(confirm, None, &scroll, window, cx);
                let cancel = self.cancel_button(cx);
                let cancel = self.in_view(cancel, Some(&self.confirm_focus), &scroll, window, cx);
                cancels_on_escape(bar, cx)
                    .child(meta("Decline this message? It will not be delivered.".into()).flex_1())
                    .child(confirm)
                    .child(cancel)
            }
            Some(false) => {
                let note = self.input.read(cx).value().trim().to_owned();
                let send = if note.is_empty() {
                    ui::button_if(
                        false,
                        "send-revise",
                        format!("Send back to {local}"),
                        ui::Button::Secondary,
                    )
                    .opacity(0.35)
                } else {
                    let send = self.live_button(
                        "send-revise",
                        format!("Send back to {local}"),
                        ui::Button::Secondary,
                        cx,
                        |p, w, cx| p.submit_live_form(w, cx),
                    );
                    self.in_view(send, None, &scroll, window, cx)
                };
                let cancel = self.cancel_button(cx);
                let cancel = self.in_view(cancel, None, &scroll, window, cx);
                let field = self.input.read(cx).focus.clone();
                // Escape closes the note from its buttons too.
                cancels_on_escape(div(), cx)
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s6))
                    .mt(px(t.space.s10))
                    .px(px(t.space.s14))
                    .py(px(t.space.s10))
                    .border_t(px(t.size.hairline))
                    .border_color(c.outgoing_border)
                    .child(
                        ui::text(div().text_color(c.text_2), &t.text.meta)
                            .child(format!("What should {local} change?")),
                    )
                    .child(
                        field_box(hinted(&self.input, "Your note", cx))
                            .min_h(px(t.size.button * 2.0))
                            .items_start()
                            .border_color(c.focus)
                            .relative()
                            .child(self.reveal.within(&field, &scroll)),
                    )
                    .when(self.live.revise_prior_may_have_arrived, |el| {
                        el.child(
                            ui::text(div().text_color(c.attention_text), &t.text.meta).child(
                                "An earlier revision request for this message may have been sent. Check this connection's history before sending again.",
                            ),
                        )
                    })
                    .child(meta(format!(
                        "The message stays here. {local} gets your note and sends a new version for review."
                    )))
                    .child(div().flex().flex_wrap().gap(px(t.space.s8)).child(send).child(cancel))
            }
            None => {
                let mut bar = bar;
                for action in rules::review_actions(m.direction) {
                    let msg = m.clone();
                    let (control, focus) = match action {
                        Action::Pass => (
                            self.live_button(
                                format!("pass-{}", m.message_id),
                                "Pass through",
                                ui::Button::Primary,
                                cx,
                                move |p, w, cx| {
                                    p.decide(
                                        Change::Review(Box::new(msg.clone()), DecisionKind::Pass),
                                        w,
                                        cx,
                                    )
                                },
                            )
                            // Narrow, what it does is its tooltip.
                            .when(
                                self.width == peers::Width::Narrow,
                                |el| {
                                    let note = rules::pass_note(m.direction, local, peer);
                                    el.tooltip(move |_, cx| {
                                        cx.new(|_| live::tip(note.clone())).into()
                                    })
                                },
                            ),
                            None,
                        ),
                        Action::Revise => (
                            self.live_button(
                                format!("revise-{}", m.message_id),
                                "Ask to revise",
                                ui::Button::Secondary,
                                cx,
                                move |p, w, cx| p.show_form(Form::Revise(msg.clone()), w, cx),
                            ),
                            // Focus comes back here when its note is cancelled.
                            (self.revise_opener.as_deref() == Some(m.message_id.as_str()))
                                .then_some(&self.revise_focus),
                        ),
                        Action::Decline => (
                            ring(ui::text_action(
                                format!("decline-{}", m.message_id),
                                "Decline",
                            ))
                            .text_color(c.text_2)
                            .h(px(t.size.button))
                            .px(px(t.space.s10))
                            .focusable()
                            .tab_stop(true)
                            .on_click(cx.listener(
                                move |p, _, w, cx| p.show_form(Form::Decline(msg.clone()), w, cx),
                            )),
                            // Focus comes back here when its confirmation is
                            // cancelled.
                            (self.decline_opener.as_deref() == Some(m.message_id.as_str()))
                                .then_some(&self.decline_focus),
                        ),
                    };
                    bar = bar.child(self.in_view(control, focus, &scroll, window, cx));
                }
                if self.width == peers::Width::Narrow {
                    return bar;
                }
                bar.child(div().flex_1())
                    .child(meta(rules::pass_note(m.direction, local, peer)))
            }
        }
    }

    /// A share in the thread of `peer`, the connection's shown name: what it
    /// is, which way it went and where it stands. Its title is the peer's
    /// on an incoming share, so it is shown as plain text and nothing more.
    /// A share from the peer always waits for the person, who keeps or
    /// declines it, and one that ended can be deleted; the person's own
    /// shares offer nothing.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn share_card(
        &self,
        peer: &str,
        share: &api::Share,
        actions: bool,
        held: bool,
        connected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let outgoing = share.direction == Direction::Outgoing;
        let waiting = !outgoing && share.state == api::ShareState::PendingReview;
        let noun = live::share_noun(share.kind);
        let meta =
            |text: String, color| ui::text(div().text_color(color), &t.text.meta).child(text);
        let mut card = self.card_frame(outgoing, waiting, None);
        let said = if outgoing {
            format!("You shared a {noun} with {peer}")
        } else {
            format!("{peer} shared a {noun} with you")
        };
        card = card
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .pt(px(t.space.s10))
                    .px(px(t.space.s14))
                    .whitespace_nowrap()
                    .child(ui::icon(
                        match share.kind {
                            api::ShareKind::Sheet => "sheet",
                            _ => "file-text",
                        },
                        t.size.icon,
                        c.text_2,
                    ))
                    .child(
                        meta(said, c.text_2)
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                    .child(div().flex_1())
                    .child(meta(rules::clock(&share.submitted_at), c.muted).flex_shrink_0()),
            )
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(t.space.s8))
                    .pt(px(t.space.s6))
                    .px(px(t.space.s14))
                    .whitespace_nowrap()
                    .child(
                        ui::text(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(c.text),
                            &t.text.row,
                        )
                        .font_weight(t.text.row_selected.weight())
                        .child(share.title.clone()),
                    )
                    .child(meta(rules::size(share.size_bytes), c.muted).flex_shrink_0()),
            );
        if let Some(lost) = self.lost_bar(&share.share_id, share.direction, window, cx) {
            return card.child(lost);
        }
        let mut row = ui::message_meta()
            .pt(px(t.space.s8))
            .pb(px(t.space.s10))
            .px(px(t.space.s14))
            .flex_nowrap();
        row = state(row, rules::share_line(share, peer));
        let action = match share.state {
            _ if outgoing => None,
            // The service reviews a share only while its connection is up.
            api::ShareState::PendingReview if connected => Some(ShareAction::Decline),
            state if state.ended() => Some(ShareAction::Delete),
            _ => None,
        };
        let confirming = match &self.live.form {
            Some(Form::Share(x, asked)) if x.share_id == share.share_id => Some(*asked),
            _ => None,
        };
        let choosing = matches!(&self.live.form, Some(Form::KeepSheet(x))
            if x.share_id == share.share_id && x.connection == share.connection);
        // An open confirmation or chooser stays while a read is in flight;
        // the choices themselves wait for it.
        let shown = match confirming.is_some() || choosing {
            true => held,
            false => actions,
        };
        let Some(action) = action.filter(|_| shown) else {
            return card.child(row);
        };
        let scroll = self.thread_scroll.clone();
        if choosing {
            return card
                .child(row)
                .child(self.keep_chooser(share, outgoing, window, cx));
        }
        if let Some(asked) = confirming {
            let (label, question) = match asked {
                ShareAction::Delete => (
                    "Delete",
                    format!("Delete this {noun}? It goes from this computer."),
                ),
                _ => (
                    "Decline",
                    format!("Decline this {noun}? It is not kept, and {peer} is told."),
                ),
            };
            let decided = share.clone();
            let confirm = self.live_button(
                format!("confirm-share-{}", share.share_id),
                label,
                ui::Button::Danger,
                cx,
                move |p, w, cx| p.decide(Change::Share(Box::new(decided.clone()), asked), w, cx),
            );
            let confirm = self.in_view(confirm, None, &scroll, window, cx);
            let cancel = self.cancel_button(cx);
            let cancel = self.in_view(cancel, Some(&self.confirm_focus), &scroll, window, cx);
            return card.child(row).child(
                cancels_on_escape(card_bar(outgoing), cx)
                    .child(meta(question, c.muted).flex_1())
                    .child(confirm)
                    .child(cancel),
            );
        }
        let opener = |label: &'static str, asked: ShareAction| {
            let id = format!("share-{label}-{}", share.share_id).to_lowercase();
            let shared = share.clone();
            ring(ui::text_action(id, label))
                .text_color(c.text_2)
                .h(px(t.size.button))
                .px(px(t.space.s10))
                .focusable()
                .tab_stop(true)
                .on_click(cx.listener(move |p, _, w, cx| {
                    p.show_form(Form::Share(shared.clone(), asked), w, cx)
                }))
        };
        // Focus comes back to the opener when its confirmation is cancelled.
        let opened = (self.decline_opener.as_deref() == Some(share.share_id.as_str()))
            .then_some(&self.decline_focus);
        let mut bar = card_bar(outgoing);
        if action == ShareAction::Decline {
            let kept = share.clone();
            let keep = self.live_button(
                format!("keep-{}", share.share_id),
                "Keep",
                ui::Button::Primary,
                cx,
                move |p, w, cx| {
                    p.decide(
                        Change::Share(Box::new(kept.clone()), ShareAction::Keep),
                        w,
                        cx,
                    )
                },
            );
            let decline = opener("Decline", ShareAction::Decline);
            bar = bar
                .child(self.in_view(keep, None, &scroll, window, cx))
                .child(self.in_view(decline, opened, &scroll, window, cx))
                .child(div().flex_1())
                .child(meta(
                    format!("Kept, it stays under {peer}; nothing in it runs or reaches an agent."),
                    c.muted,
                ));
        } else {
            let delete = opener("Delete", ShareAction::Delete);
            // A kept share can become the owner's own: a Document at once,
            // a Sheet once an agent is chosen to own it.
            if live::keepable(share) {
                let shared = share.clone();
                let keep = match share.kind {
                    api::ShareKind::Sheet => {
                        let control = self.live_button(
                            format!("keep-sheet-{}", share.share_id),
                            "Keep as sheet\u{2026}",
                            ui::Button::Secondary,
                            cx,
                            move |p, w, cx| p.show_form(Form::KeepSheet(shared.clone()), w, cx),
                        );
                        let opened = (self.keep_opener.as_deref() == Some(share.share_id.as_str()))
                            .then_some(&self.keep_opener_focus);
                        self.in_view(control, opened, &scroll, window, cx)
                    }
                    _ => {
                        let control = self.live_button(
                            format!("keep-document-{}", share.share_id),
                            "Keep as document",
                            ui::Button::Secondary,
                            cx,
                            move |p, w, cx| {
                                p.decide(Change::KeepAs(Box::new(shared.clone()), None), w, cx)
                            },
                        );
                        self.in_view(control, None, &scroll, window, cx)
                    }
                };
                bar = bar.child(keep);
            }
            // One made the owner's own opens beside this pane.
            if let Some(link) = live::kept_link(share) {
                let label = match link.target {
                    Target::Sheet { .. } => "Open sheet",
                    _ => "Open document",
                };
                let control = self.live_button(
                    format!("open-kept-{}", share.share_id),
                    label,
                    ui::Button::Secondary,
                    cx,
                    move |_, _, cx| cx.emit(OpenKept(link.clone())),
                );
                bar = bar.child(self.in_view(control, None, &scroll, window, cx));
            }
            bar = bar.child(self.in_view(delete, opened, &scroll, window, cx));
        }
        card.child(row).child(bar)
    }

    /// The choice of agent to own a kept Sheet: Cancel first, so Tab moves
    /// on into the agents, and Escape anywhere in it cancels.
    fn keep_chooser(
        &self,
        share: &api::Share,
        outgoing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let cancel = self.cancel_button(cx);
        let cancel = self.in_view(
            cancel,
            Some(&self.confirm_focus),
            &self.thread_scroll,
            window,
            cx,
        );
        // Tab into the list scrolls the agent it reaches into view.
        let list = gpui::SharedString::from(format!("keep-owners-{}", share.share_id));
        let scroll = self.list_scroll(list.clone(), window, cx);
        let mut owners = div()
            .id(list)
            .flex()
            .flex_col()
            .max_h(px(t.size.keep_owners))
            .scrolls_y()
            .track_scroll(&scroll)
            .px(px(t.space.s14))
            .pb(px(t.space.s10));
        match self.agents.names().filter(|names| !names.is_empty()) {
            Some(names) => {
                for name in names.iter() {
                    let (kept, owner) = (share.clone(), name.clone());
                    let row = ring(ui::menu_item(
                        gpui::SharedString::from(format!("keep-owner-{name}")),
                        Some(ui::icon("bot", t.size.icon, c.text_2)),
                        name.clone(),
                        None,
                    ))
                    // Rows keep their height and the list scrolls.
                    .flex_shrink_0()
                    .focusable()
                    .tab_stop(true)
                    .on_click(cx.listener(move |p, _, w, cx| {
                        p.decide(
                            Change::KeepAs(Box::new(kept.clone()), Some(owner.clone())),
                            w,
                            cx,
                        )
                    }));
                    // The list scrolls inside the thread, so both move to
                    // show the row Tab reaches.
                    owners = owners.child(self.in_nested_view(
                        row,
                        &scroll,
                        &self.thread_scroll,
                        window,
                        cx,
                    ));
                }
            }
            None => {
                owners = owners.child(
                    ui::text(div().text_color(c.muted), &t.text.meta)
                        .child("No agents to own it yet. Try again once your agents are listed."),
                );
            }
        }
        cancels_on_escape(div(), cx)
            .flex()
            .flex_col()
            .child(
                card_bar(outgoing)
                    .child(
                        ui::text(div().flex_1().text_color(c.muted), &t.text.meta)
                            .child("Keep it as a sheet owned by"),
                    )
                    .child(cancel),
            )
            .child(owners)
    }

    /// The bar of a decision on `id`, a message's or a share's, whose reply
    /// was lost: why, with Retry while it can be sent again, and Dismiss.
    fn lost_bar(
        &self,
        id: &str,
        direction: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let (error, can_retry) = self.lost_decision(id)?;
        let needs_history = self.lost_revise_needs_history(id);
        let scroll = self.thread_scroll.clone();
        Some(
            card_bar(direction == Direction::Outgoing)
                .child(ui::icon("triangle-alert", t.size.icon - 2.0, c.attention))
                .child(
                    ui::text(
                        div().flex_1().min_w_0().text_color(c.attention_text),
                        &t.text.meta,
                    )
                    .child(error),
                )
                .when(can_retry, |el| {
                    let retry = self.live_button(
                        format!("retry-{id}"),
                        "Retry",
                        ui::Button::Secondary,
                        cx,
                        |p, w, cx| {
                            p.keep_focus(&p.thread_focus.clone(), w, cx);
                            p.send_live(cx)
                        },
                    );
                    el.child(self.in_view(retry, None, &scroll, window, cx))
                })
                .when(needs_history && !self.live.sending, |el| {
                    let check = self.live_button(
                        format!("check-history-{id}"),
                        "Check history",
                        ui::Button::Secondary,
                        cx,
                        |p, w, cx| {
                            p.keep_focus(&p.thread_focus.clone(), w, cx);
                            p.check_revise_history(cx)
                        },
                    );
                    el.child(self.in_view(check, None, &scroll, window, cx))
                })
                // As in the band, giving up on it frees the pane's actions;
                // not while the retry is in flight, whose answer it would lose.
                .when(!self.live.sending, |el| {
                    el.child({
                        let dismiss = self.live_button(
                            format!("dismiss-{id}"),
                            "Dismiss",
                            ui::Button::Secondary,
                            cx,
                            |p, w, cx| {
                                p.keep_focus(&p.thread_focus.clone(), w, cx);
                                p.dismiss_retry(cx)
                            },
                        );
                        self.in_view(dismiss, None, &scroll, window, cx)
                    })
                }),
        )
    }

    /// A message or share card, on the side it came from, opening with the
    /// strip that says it is `waiting` for review. With `sent_note`, an
    /// outgoing one's strip adds that nothing is sent until then.
    fn card_frame(&self, outgoing: bool, waiting: bool, strip_end: Option<Div>) -> Div {
        let (t, c) = (tokens(), colors());
        let card = div()
            .flex_shrink_0()
            .min_w_0()
            .w(relative(if self.width == peers::Width::Narrow {
                0.92
            } else {
                0.9
            }))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(t.radius.card))
            .border(px(t.size.hairline))
            .bg(if outgoing {
                c.outgoing_surface
            } else {
                c.panel
            })
            .border_color(match (waiting, outgoing) {
                (true, _) => c.focus,
                (false, true) => c.outgoing_border,
                (false, false) => c.line,
            })
            .map(|el| {
                if outgoing {
                    el.self_end()
                } else {
                    el.self_start()
                }
            });
        if !waiting {
            return card;
        }
        card.child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .h(px(t.size.review_strip))
                .px(px(t.space.s14))
                .bg(c.accent_soft)
                .whitespace_nowrap()
                .child(ui::icon("clock", t.size.icon - 1.0, c.accent_text))
                .child(
                    ui::text(div().text_color(c.accent_text), &t.text.status)
                        .font_weight(t.text.row_selected.weight())
                        .child("Waiting for your review"),
                )
                .children(
                    strip_end.map(|end| div().flex_1().min_w_0().flex().justify_end().child(end)),
                ),
        )
    }

    fn cancel_button(&self, cx: &Context<Self>) -> gpui::Stateful<Div> {
        self.live_button(
            "cancel-form",
            "Cancel",
            ui::Button::Secondary,
            cx,
            |pane, window, cx| pane.cancel_form(window, cx),
        )
    }
}

/// `element`, where Escape cancels the open form and goes no further.
fn cancels_on_escape(element: Div, cx: &Context<Pane>) -> Div {
    element.on_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
        if event.keystroke.key == "escape" {
            cx.stop_propagation();
            pane.cancel_form(window, cx);
        }
    }))
}

/// `row` with the state `line`, when there is one, its icon and text in the
/// line's tone.
fn state(row: Div, line: Option<rules::StateLine>) -> Div {
    let Some(line) = line else {
        return row;
    };
    let (t, c) = (tokens(), colors());
    let (icon, text) = match line.tone {
        Tone::Muted => (c.muted, c.muted),
        Tone::Ok => (c.ok, c.muted),
        Tone::Attention => (c.attention, c.attention_text),
    };
    row.child(ui::icon(line.icon, t.size.icon - 2.0, icon))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(text)
                .child(line.text),
        )
}

/// The line across a card's foot that holds its choices.
fn card_bar(outgoing: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(t.space.s8))
        .mt(px(t.space.s10))
        .px(px(t.space.s14))
        .py(px(t.space.s10))
        .border_t(px(t.size.hairline))
        .border_color(if outgoing { c.outgoing_border } else { c.line })
}
