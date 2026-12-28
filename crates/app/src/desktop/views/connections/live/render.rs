//! How the Connections pane draws a live connection: its forms, header,
//! controls and the thread of shares and events.

use super::*;
use crate::desktop::components::Scrolling as _;

impl Pane {
    pub(in crate::desktop::views::connections) fn live_button(
        &self,
        id: impl Into<String>,
        label: impl Into<String>,
        style: ui::Button,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        self.live_control(ui::button(id.into(), label.into(), style), cx, action)
    }

    /// [`Self::live_button`] led by an icon.
    pub(in crate::desktop::views::connections) fn live_icon_button(
        &self,
        id: impl Into<String>,
        icon: &'static str,
        label: impl Into<String>,
        style: ui::Button,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        let button = ui::icon_label_button(id.into(), icon, label.into(), style);
        self.live_control(button, cx, action)
    }

    /// `button` as a control of the pane: reached with Tab, and `action` on
    /// a press.
    pub(in crate::desktop::views::connections) fn live_control(
        &self,
        button: gpui::Stateful<Div>,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        button
            .focus_visible(|el| {
                el.border(px(tokens().size.focus_ring))
                    .border_color(colors().focus)
            })
            .focusable()
            .tab_stop(true)
            .on_click(cx.listener(move |pane, _, window, cx| action(pane, window, cx)))
    }

    pub(in crate::desktop::views::connections) fn show_form(
        &mut self,
        form: Form,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = Menu::None;
        // A confirmation takes focus on its Cancel; Escape there cancels.
        match &form {
            Form::Decline(m) => self.decline_opener = Some(m.message_id.clone()),
            Form::Share(share, _) => self.decline_opener = Some(share.share_id.clone()),
            Form::KeepSheet(share) => self.keep_opener = Some(share.share_id.clone()),
            Form::Revise(m) => self.revise_opener = Some(m.message_id.clone()),
            _ => {}
        }
        if matches!(
            &form,
            Form::Disconnect(_)
                | Form::Withdraw(_)
                | Form::Remove(_)
                | Form::Decline(_)
                | Form::Share(..)
                | Form::KeepSheet(_)
        ) {
            window.focus(&self.confirm_focus, cx);
        }
        if matches!(&form, Form::Connect) {
            self.name_input.update(cx, |field, cx| field.clear(cx));
        }
        if matches!(&form, Form::Connect | Form::Revise(_)) {
            let restored = match &form {
                Form::Revise(message) if self.preview.is_none() => {
                    let profile_id = &self.live.connection.identity().profile_id;
                    let key = crate::desktop::drafts::DraftKey::ConnectionRevise {
                        generation: message.connection.generation.clone(),
                        message_id: message.message_id.clone(),
                    };
                    crate::desktop::drafts::get(profile_id, &key).and_then(|record| {
                        match record.draft {
                            Some(crate::desktop::drafts::DraftData::ConnectionRevise {
                                note,
                                ..
                            }) => Some((note, record.edit_gen, record.prior_may_have_arrived)),
                            _ => None,
                        }
                    })
                }
                _ => None,
            };
            if let Some((note, edit_gen, prior_warn)) = &restored {
                self.live.restored_revise_text = Some(note.clone());
                self.live.revise_edit_gen = *edit_gen;
                self.live.revise_prior_may_have_arrived = *prior_warn;
            } else {
                self.live.restored_revise_text = None;
                self.live.revise_prior_may_have_arrived = false;
            }
            self.input.update(cx, |field, cx| {
                field.set_multiline(matches!(&form, Form::Revise(_)), cx);
                field.clear(cx);
                if let Some((note, _, _)) = restored {
                    field.set_value(&note, cx);
                }
                window.focus(&field.focus, cx);
            });
        }
        // Not while Agent Interface Core cannot be read: the popover would
        // draw only once it can, maybe long after.
        self.connect_keys
            .set(matches!(&form, Form::Connect) && self.live.inbox.read(cx).error.is_none());
        self.live.form = Some(form);
        cx.notify();
    }

    /// Connect a profile's popover: paste another profile's ID, checked as
    /// it is typed, or copy this one's to send them. A profile already
    /// asked or connected is shown instead of asked again; while the
    /// request goes it folds to one row, and a request not sent says why.
    pub(in crate::desktop::views::connections) fn connect_panel(
        &self,
        local: &str,
        actions: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> crate::desktop::components::Scrolls {
        // Only while the keys are still with this pane or what holds it:
        // something opened meanwhile, such as Settings, keeps them.
        if self.connect_keys.take()
            && (window.focused(cx).is_none()
                || self.root_focus.contains_focused(window, cx)
                || self.root_focus.within_focused(window, cx))
        {
            let focus = self.input.read(cx).focus.clone();
            window.focus(&focus, cx);
        }
        let (t, c) = (tokens(), colors());
        let scroll = self.list_scroll("connect-panel-scroll", window, cx);
        let meta = |text: String| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let check = rules::check_id(self.input.read(cx).value(), local);
        let invite = self
            .live
            .retry
            .as_ref()
            .filter(|pending| matches!(pending.action, Change::Invite(..)));
        let sending = self.live.sending && invite.is_some();
        let failure = self
            .connect_failure
            .clone()
            .or_else(|| invite.and_then(|pending| pending.error.clone()));
        let entered = match (&check, invite.map(|pending| &pending.action)) {
            (_, Some(Change::Invite(id, _))) => Some(id.clone()),
            (rules::IdCheck::Valid { id, .. }, _) => Some(id.clone()),
            _ => None,
        };
        // The name the request carries, or will.
        let named = match invite.map(|pending| &pending.action) {
            Some(Change::Invite(_, name)) => name.clone(),
            _ => self.typed_name(cx),
        };
        // The profile asked for, on a tile: its mark, its name and under it
        // `second`, its fingerprint or what stands with it already.
        let profile_row = |name: Option<&str>, second: Div| {
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s10))
                .min_w_0()
                .px(px(t.space.s10))
                .py(px(t.space.s8))
                .rounded(px(t.radius.row))
                .bg(c.panel)
                .child(peer_mark(name, t.size.access_mark))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            ui::text(
                                div()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_color(c.text),
                                &t.text.row_selected,
                            )
                            .child(rules::display_name(name).to_owned()),
                        )
                        .child(second),
                )
        };
        let fingerprint = |id: &str| {
            ui::text(div().font_family(t.font.mono.clone()), &t.text.key)
                .text_color(c.muted)
                .child(rules::fingerprint(id))
        };
        let cancel = ring(ui::text_action("live-cancel", "Cancel"))
            .focusable()
            .tab_stop(true)
            .on_click(cx.listener(|pane, _, window, cx| {
                pane.close_connect(cx);
                pane.focus_after_connect(window, cx);
            }));
        let cancel = self.in_view(cancel, None, &scroll, window, cx);
        let mut panel = ui::menu()
            .id("connect-panel")
            // A press on the popover is not also a press on the row under it.
            .occlude()
            .track_focus(&self.connect_focus)
            .w(px(t.size.connect_popover))
            // Definite, so a wrapping row is measured at the width it gets.
            .max_w(window.viewport_size().width - px(t.space.s16))
            .max_h(
                px(t.size.connect_popover * 1.6)
                    .min(window.viewport_size().height - px(t.space.s16)),
            )
            .scrolls_y()
            .track_scroll(&scroll)
            .p(px(t.space.s14))
            .gap(px(t.space.s12))
            .on_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    // A request going cannot be called back.
                    if !pane.sending_request() {
                        pane.close_connect(cx);
                        pane.focus_after_connect(window, cx);
                    }
                }
            }))
            .on_mouse_down_out(cx.listener(|pane, _, window, cx| {
                if pane.sending_request() {
                    return;
                }
                // Focus anywhere in the closing popover goes back to the
                // button that opened it.
                if pane.connect_focus.contains_focused(window, cx) {
                    pane.keep_focus(&pane.entry.clone(), window, cx);
                }
                pane.dismissed = Some((Menu::Connect, std::time::Instant::now()));
                pane.close_connect(cx)
            }));
        // A request held for Pro went: to whom, and the plan now.
        if let Some(sent) = self.sent_note(cx) {
            return panel.child(sent);
        }
        panel = panel.child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    ui::text(div().flex_1().text_color(c.text), &t.text.workspace)
                        .child("Connect a profile"),
                )
                .when(!sending, |el| el.child(ui::keycap("esc"))),
        );
        if sending && let Some(id) = &entered {
            return panel
                .child(profile_row(named.as_deref(), fingerprint(id)))
                .child(
                    div()
                        .flex()
                        .child(ui::busy_button("live-submit", "Sending request")),
                );
        }
        // Held for a Pro sign-in: the form folds to one row, and the Pro
        // card says where the sign-in stands.
        if let Some(id) = self.held(cx)
            && let Some(card) = self.held_card(&id, window, cx)
        {
            let name = self.held_name().map(str::to_owned);
            return panel
                .child(
                    profile_row(name.as_deref(), fingerprint(&id))
                        .child(meta("Held".into()).flex_shrink_0()),
                )
                .child(card);
        }
        if let (Some(reason), Some(id)) = (failure, &entered) {
            let edit = ring(ui::text_action("connect-edit", "Edit"))
                .focusable()
                .tab_stop(true)
                .on_click(cx.listener(|pane, _, window, cx| {
                    pane.connect_failure = None;
                    pane.live.retry = None;
                    let field = pane.input.read(cx).focus.clone();
                    window.focus(&field, cx);
                    cx.notify();
                }));
            let again = id.clone();
            let ready = if invite.is_some() {
                self.can_send_again()
            } else {
                actions
            };
            let retry = self.live_control(
                ui::button_if(ready, "live-submit", "Try again", ui::Button::Primary),
                cx,
                move |pane, _, cx| {
                    // A reply that was lost goes again under its own key; a
                    // refusal starts a new request.
                    if pane.live.retry.is_some() {
                        pane.send_live(cx);
                    } else {
                        pane.change(Change::Invite(again.clone(), pane.typed_name(cx)), cx);
                    }
                },
            );
            let retry = retry.debug_selector(|| "connect-retry".into());
            let retry = if ready {
                self.in_view(retry, None, &scroll, window, cx)
            } else {
                retry.border_color(c.menu_line)
            };
            return panel
                .child(
                    div().flex().items_center().gap(px(t.space.s8)).child(
                        profile_row(named.as_deref(), fingerprint(id))
                            .flex_1()
                            .child(self.in_view(edit, None, &scroll, window, cx)),
                    ),
                )
                .child(ui::callout(
                    ui::Callout::Attention,
                    Some("The request wasn\u{2019}t sent"),
                    format!(
                        "{} What you entered is kept.",
                        rules::sentence(reason.trim_end_matches('.')) + "."
                    ),
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(retry)
                        .child(cancel),
                );
        }
        // A profile already asked or connected: say so calmly and show it.
        let found = match &check {
            rules::IdCheck::Valid { id, .. } => self.overview().and_then(|o| {
                let selection = existing(o, id)?;
                let (name, line, open) = match &selection {
                    Selection::Peer(g) => {
                        let name = o
                            .connections
                            .iter()
                            .find(|p| &p.connection == g)
                            .and_then(|p| p.name().map(str::to_owned));
                        let shown = rules::display_name(name.as_deref()).to_owned();
                        (
                            name,
                            format!("You are connected to {shown}."),
                            format!("Open {shown}"),
                        )
                    }
                    Selection::Request(request) => {
                        let r = o.invitations.iter().find(|r| &r.request_id == request)?;
                        let today = chrono::Local::now().date_naive();
                        let asked = r
                            .requested_at
                            .as_deref()
                            .and_then(|at| rules::when(at, today));
                        let line = if r.direction == Direction::Incoming {
                            asked.map_or("They already asked to connect.".to_owned(), |at| {
                                format!("They asked to connect {at}.")
                            })
                        } else {
                            let asked = asked.map_or("You already asked.".to_owned(), |at| {
                                format!("You asked {at}.")
                            });
                            match rules::underway(r, chrono::Utc::now(), today) {
                                Some(_) => format!("{asked} It hasn\u{2019}t reached them yet."),
                                None => format!("{asked} Still waiting for them."),
                            }
                        };
                        let open = if r.direction == Direction::Incoming {
                            "Review their request"
                        } else {
                            "Show request"
                        };
                        (r.name().map(str::to_owned), line, open.to_owned())
                    }
                };
                Some((name, line, open))
            }),
            _ => None,
        };
        let status = match (&check, &found) {
            (_, Some(_)) | (rules::IdCheck::Empty, _) => None,
            (rules::IdCheck::Valid { ending, .. }, _) => Some(
                ui::text(
                    div().flex().items_center().gap(px(t.space.s4)),
                    &t.text.meta,
                )
                .text_color(c.muted)
                .child(ui::icon("check", t.size.icon - 2.0, c.ok))
                .child("Valid ID, ending")
                .child(
                    ui::text(div().font_family(t.font.mono.clone()), &t.text.key)
                        .text_color(c.text_2)
                        .child(ending.clone()),
                ),
            ),
            (rules::IdCheck::Invalid(reason), _) => {
                Some(ui::text(div().text_color(c.attention_text), &t.text.meta).child(*reason))
            }
        };
        let valid = matches!(check, rules::IdCheck::Valid { .. });
        let known = found.is_some();
        // Without Pro, a new request starts Pro, or waits for it.
        let new_id = match &check {
            rules::IdCheck::Valid { id, .. } if !known => Some(id.clone()),
            _ => None,
        };
        let offer = (!known)
            .then(|| self.free_offer(new_id.clone(), cx))
            .flatten();
        let plan = (!known && offer.is_none())
            .then(|| self.plan_card(new_id.as_deref(), window, cx))
            .flatten();
        let gated = offer.is_some() || plan.is_some();
        // Opening what is already there needs no Agent Interface Core.
        let send = if valid && (actions || found.is_some()) {
            let send = self.live_button(
                "live-submit",
                found
                    .as_ref()
                    .map_or_else(|| "Send request".to_owned(), |(.., open)| open.clone()),
                ui::Button::Primary,
                cx,
                |pane, window, cx| {
                    pane.submit_live_form(window, cx);
                    pane.focus_after_connect(window, cx);
                },
            );
            self.in_view(send, None, &scroll, window, cx)
        } else {
            ui::button_if(false, "live-submit", "Send request", ui::Button::Primary)
                .border_color(c.menu_line)
        };
        let copied = self.copied.as_deref() == Some("copy-local-id-popover");
        let mine = local.to_owned();
        let copy =
            peers::small_button(
                "copy-local-id-popover",
                if copied { "Copied" } else { "Copy ID" },
            )
            .on_click(cx.listener(move |p, _, _, cx| {
                p.copy("copy-local-id-popover".into(), mine.clone(), cx)
            }));
        let copy = self.in_view(copy, None, &scroll, window, cx);
        let field = self.input.read(cx).focus.clone();
        panel = panel.child(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .child(meta("Their connection ID".into()))
                .child(
                    ui::field_frame(field.is_focused(window))
                        .child(hinted(&self.input, "v1:…", cx))
                        .font_family(t.font.mono.clone())
                        .text_color(c.text)
                        .relative()
                        .child(self.reveal.within(&field, &scroll)),
                )
                .children(status),
        );
        panel = match found {
            Some((name, line, _)) => panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s6))
                    .child(
                        profile_row(name.as_deref(), meta(line))
                            .border(px(t.size.hairline))
                            .border_color(c.line),
                    ),
            ),
            None if gated => panel
                .child(self.name_box(&scroll, window, cx))
                .children(offer)
                .children(plan),
            None => panel
                .child(self.name_box(&scroll, window, cx))
                .child(meta(
                    "They have to accept before any message flows. Both directions start on Review."
                        .into(),
                ))
                .when(!actions, |el| {
                    el.child(meta("Sending is paused until Agent Interface Core answers.".into()))
                }),
        };
        panel
            .when(!gated, |panel| {
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(send)
                        .child(cancel)
                        // Enter sends from the field.
                        .when(valid && !known, |el| {
                            el.child(div().flex_1()).child(ui::keycap("\u{21b5}"))
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .pt(px(t.space.s12))
                    .border_t(px(t.size.hairline))
                    .border_color(c.line_strong)
                    .whitespace_nowrap()
                    .child(
                        ui::text(
                            div().flex_1().min_w_0().overflow_hidden().text_ellipsis(),
                            &t.text.meta,
                        )
                        .text_color(c.muted)
                        .child("Or send them yours: ")
                        .child(
                            ui::text(div().font_family(t.font.mono.clone()), &t.text.key)
                                .text_color(c.text_2)
                                .child(rules::fingerprint(local)),
                        )
                        .flex()
                        .items_center(),
                    )
                    .child(copy),
            )
    }

    /// The optional name field under a profile's ID: the owner's own name
    /// for it, which their list shows from the start.
    pub(in crate::desktop::views::connections) fn name_box(
        &self,
        scroll: &gpui::ScrollHandle,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let focus = self.name_input.read(cx).focus.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .child(
                ui::text(div().text_color(c.muted), &t.text.meta)
                    .child("Name, for your list (optional)"),
            )
            .child(
                ui::field_frame(focus.is_focused(window))
                    .child(hinted(&self.name_input, "Such as their name or team", cx))
                    .text_color(c.text)
                    .relative()
                    .child(self.reveal.within(&focus, scroll)),
            )
    }

    pub(in crate::desktop::views::connections) fn copy_button(
        &self,
        id: &'static str,
        label: &'static str,
        local: String,
        entry: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let copied = self.copied.as_deref() == Some(id);
        let button = self.live_button(
            id,
            if copied { "Copied" } else { label },
            ui::Button::Secondary,
            cx,
            move |p, _, cx| p.copy(id.into(), local.clone(), cx),
        );
        if entry {
            button.track_focus(&self.entry)
        } else {
            button
        }
    }

    pub(super) fn live_older(&mut self, cx: &mut Context<Self>) {
        let Some(Selection::Peer(id)) = self.live.selected.clone() else {
            return;
        };
        let Some(snapshot) = &self.live.snapshot else {
            return;
        };
        if snapshot.selection != self.live.selected || self.live.older_loading {
            return;
        }
        let Some(before) = snapshot.history.as_ref().and_then(|h| h.older.clone()) else {
            return;
        };
        self.live.older_loading = true;
        let c = self.live.connection.clone();
        let req = id.clone();
        let cursor = before.clone();
        let read = cx
            .background_executor()
            .spawn(async move { c.peer_history(&req, Some(&cursor)) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |pane, cx| {
                pane.live.older_loading = false;
                if pane.live.selected == Some(Selection::Peer(id))
                    && let Some(history) =
                        pane.live.snapshot.as_mut().and_then(|s| s.history.as_mut())
                    && history.older.as_ref() == Some(&before)
                {
                    match result {
                        Ok(mut page) if page.older.as_ref() != Some(&before) => {
                            prepend(history, &mut page);
                            pane.live.oldest = page.items.first().map(|m| m.message_id.clone());
                            if pane.live.reading {
                                pane.live.dirty = true;
                            }
                            *history = page;
                        }
                        // Said of the press alone: the records stay as last read.
                        Err(error) if let Some(said) = error.home_unread() => {
                            pane.live.notice = Some(Notice::refused(said.into()));
                        }
                        _ => pane.live.status = Some("Could not read older history".into()),
                    }
                }
                if pane.live.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// How a connection's header fits its width now.
    pub(in crate::desktop::views::connections) fn header_fit(&self) -> peers::HeaderFit {
        peers::header_fit(self.width, self.pane_width)
    }

    /// Each gate's label and its Review and Auto segments, in a row or,
    /// in the folded gates' menu, `stacked`. Without `words` a label is its
    /// direction icon, with the word as its tooltip and accessible name.
    fn gate_rows(
        &self,
        peer: &api::Peer,
        actions: bool,
        stacked: bool,
        words: bool,
        cx: &Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let mut controls = div().flex().items_center().gap(px(t.space.s6));
        for (direction, icon, label, current) in [
            (
                Direction::Incoming,
                "arrow-down-left",
                "Incoming",
                peer.gates.incoming,
            ),
            (
                Direction::Outgoing,
                "arrow-up-right",
                "Outgoing",
                peer.gates.outgoing,
            ),
        ] {
            controls = controls.child(
                ui::text(
                    div()
                        .id(format!("gate-label-{direction:?}"))
                        .flex()
                        .items_center()
                        .gap(px(t.space.s6))
                        .when(direction == Direction::Outgoing && !stacked, |el| {
                            el.ml(px(t.space.s6))
                        })
                        .text_color(c.muted),
                    &t.text.meta,
                )
                .child(ui::icon(icon, t.size.icon - 2.0, c.muted))
                .map(|el| {
                    if words {
                        el.child(label)
                    } else {
                        el.tooltip(move |_, cx| cx.new(|_| tip(label)).into())
                    }
                }),
            );
            if current == Policy::Unknown {
                controls = controls.child(ui::tag("unknown to this version", ui::Tone::Quiet));
                continue;
            }
            let mut segments = ui::segments();
            for (choice, on, change) in
                gate_choices(&peer.connection.generation, direction, current)
            {
                let mut segment = gate_segment(direction, label, choice, on);
                if choice == Policy::Auto {
                    segment = segment.tooltip(|_, cx| cx.new(|_| tip(AUTO_NOTE)).into());
                }
                if let Some(change) = change.filter(|_| actions) {
                    segment = segment
                        .on_click(cx.listener(move |p, _, _, cx| p.change(change.clone(), cx)));
                }
                segments = segments.child(segment);
            }
            controls = controls.child(
                segments
                    .border(px(t.size.hairline))
                    .border_color(c.line_strong),
            );
        }
        controls
    }

    /// Both gates as Review and Auto, each applied as it is chosen, then the
    /// ⋯ menu with Copy connection ID and Disconnect.
    /// A connection's gates in its header: two rows, or folded into one
    /// button when there is no room.
    pub(super) fn peer_controls(&self, peer: &api::Peer, actions: bool, cx: &Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let mut controls = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6));
        let gates = self.header_fit().gates;
        if gates == peers::Gates::Folded {
            // Without room for both rows, the gates fold into one button
            // that opens them.
            let letter = |policy: Policy| match policy {
                Policy::Review => "Review",
                Policy::Auto => "Auto",
                Policy::Unknown => "?",
            };
            let mut gates = div().relative().child(
                ui::text(
                    div()
                        .id("folded-gates")
                        .focus_visible(|el| {
                            el.border(px(tokens().size.focus_ring))
                                .border_color(colors().focus)
                        })
                        .flex()
                        .items_center()
                        .gap(px(t.space.s6))
                        .h(px(t.size.icon_button + t.space.s4))
                        .px(px(t.space.s8))
                        .rounded(px(t.radius.row))
                        .border(px(t.size.hairline))
                        .border_color(c.line_strong)
                        .bg(c.field)
                        .text_color(c.text_2)
                        .cursor_pointer()
                        .hover(|el| el.bg(colors().hover)),
                    &t.text.meta,
                )
                .child(ui::icon("arrow-down-left", t.size.icon - 2.0, c.muted))
                .child(letter(peer.gates.incoming))
                .child(ui::icon("arrow-up-right", t.size.icon - 2.0, c.muted))
                .child(letter(peer.gates.outgoing))
                .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
                .track_focus(&self.gates_focus)
                .on_click(cx.listener(|p, _, w, cx| p.toggle_menu(Menu::Gates, w, cx))),
            );
            if self.menu == Menu::Gates {
                gates = gates.child(
                    gpui::deferred(
                        self.menu_frame(cx)
                            .absolute()
                            .top(px(t.size.icon_button + t.space.s4))
                            .right_0()
                            .gap(px(t.space.s8))
                            .child(
                                self.gate_rows(peer, actions, true, true, cx)
                                    .flex_col()
                                    .items_start(),
                            ),
                    )
                    .with_priority(1),
                );
            }
            controls = controls.child(gates);
        } else {
            controls = controls.child(self.gate_rows(
                peer,
                actions,
                false,
                gates == peers::Gates::Words,
                cx,
            ));
        }
        controls
    }

    /// The preview's records as a read of the service would give them.
    fn sample_snapshot(&self, sample: &model::Sample) -> Snapshot {
        let selection = resolve(&sample.overview, self.live.selected.clone());
        let history = match &selection {
            Some(Selection::Peer(generation)) => Some(sample.history(generation)),
            _ => None,
        };
        Snapshot {
            summary: Arc::new(Summary::with_counts(
                sample.overview.clone(),
                sample.counts(),
            )),
            selection,
            history,
            shares: None,
        }
    }

    pub(in crate::desktop::views::connections) fn live_view(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let view = div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col();
        let refresh = |cx: &Context<Self>| {
            self.live_button(
                "live-refresh",
                "Retry",
                ui::Button::Secondary,
                cx,
                |pane, window, cx| {
                    pane.keep_focus(&pane.entry.clone(), window, cx);
                    pane.live.inbox.update(cx, |inbox, cx| inbox.refresh(cx))
                },
            )
        };
        let sample = self
            .preview
            .as_ref()
            .map(|sample| self.sample_snapshot(sample));
        let Some(s) = sample.as_ref().or(self.live.snapshot.as_ref()) else {
            let failed = self.live.status.clone();
            return view.child(ui::empty_state(
                ui::empty_tile(
                    "unplug",
                    c.selected,
                    if failed.is_some() {
                        c.attention
                    } else {
                        c.muted
                    },
                ),
                if failed.is_some() {
                    "Connections unavailable"
                } else {
                    "Reading profile connections…"
                },
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(t.space.s12))
                    .children(failed)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_center()
                            .gap(px(t.space.s8))
                            .child(refresh(cx))
                            .child(
                                self.live_button(
                                    "preview-connections",
                                    "Preview with sample data",
                                    ui::Button::Secondary,
                                    cx,
                                    |pane, _, cx| pane.preview(true, cx),
                                )
                                .track_focus(&self.entry),
                            ),
                    ),
            ));
        };
        let preview = self.preview.is_some();
        let actions = preview
            || self.live.stream_ok
                && !self.live.reading
                && !self.live.sending
                && self.live.status.is_none()
                && self.live.retry.is_none();
        // An invitation waits only for the service, not for a read in flight.
        let can_send = preview
            || self.live.stream_ok
                && !self.live.sending
                && self.live.status.is_none()
                && self.live.retry.is_none();
        let page = if self.live.selected.is_none() {
            self.list_page(&s.summary, self.notice_bar(s, cx), can_send, window, cx)
        } else {
            loop {
                // As in a reader: a block that changed after earlier ones
                // were drawn clears the selection, so draw them again.
                self.selection.borrow_mut().begin();
                let page = self.detail_page(s, actions, can_send, window, cx);
                if !self.selection.borrow_mut().finish() {
                    break page;
                }
            }
        };
        let mut view = view.child(page).child(selection::events(cx));
        // The preview's records never reach Agent Interface Core; while updates
        // stop, or a read fails, the band says so.
        if preview {
            view = view.child(
                band(
                    "Sample data · actions apply only to this preview".into(),
                    true,
                    false,
                )
                .child(self.live_button(
                    "exit-preview",
                    "Exit preview",
                    ui::Button::Secondary,
                    cx,
                    |pane, window, cx| {
                        pane.keep_focus(&pane.entry.clone(), window, cx);
                        pane.preview(false, cx)
                    },
                )),
            );
        } else if !self.live.stream_ok {
            // Not the person's failure: the band stays quiet. Without a reason the
            // profile's home is away, which the profile's line says.
            if self.live.status.is_some() {
                view = view.child(
                    band(
                        "Agent Interface Core isn\u{2019}t sending updates. Reconnecting…".into(),
                        true,
                        true,
                    )
                    .child(
                        ui::text(div().text_color(colors().muted), &tokens().text.meta)
                            .child("Sending is paused until it answers."),
                    ),
                );
            }
        } else if let Some(error) = &self.live.status {
            view = view.child(band(error.clone(), false, false).child(refresh(cx)));
        }
        view.child(self.footer(s, cx))
    }

    /// The pane's bottom row: Escape back to the list from a page, and what
    /// waits on the person, which opens the next of it.
    fn footer(&self, s: &Snapshot, cx: &Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let waiting = s.summary.reviews();
        let requests = s.summary.requests();
        let count = [
            (requests, "request", "requests"),
            (
                waiting,
                "waiting for your review",
                "waiting for your review",
            ),
        ]
        .into_iter()
        .filter(|(n, ..)| *n > 0)
        .map(|(n, one, many)| format!("{n} {}", if n == 1 { one } else { many }))
        .collect::<Vec<_>>()
        .join(" · ");
        let mut footer = ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s8))
                .h(px(t.size.view_footer))
                .border_t(px(t.size.hairline))
                .border_color(c.line)
                .text_color(c.muted),
            &t.text.meta,
        )
        .when(self.live.selected.is_some(), |el| {
            el.child(ui::keycap("esc")).child("Connections")
        })
        .child(div().flex_1());
        // The count opens the next connection waiting on the person.
        let next = peers::next_waiting(&peers::entries(&s.summary), self.live.selected.as_ref());
        if !count.is_empty()
            && let Some(next) = next
        {
            footer = footer.child(
                ring(
                    div()
                        .id("next-waiting")
                        .flex_shrink_0()
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .text_color(c.accent_text)
                        .hover(|el| el.underline()),
                )
                .child(count)
                .on_click(
                    cx.listener(move |p, _, window, cx| p.open_row(next.clone(), window, cx)),
                ),
            );
        } else if !count.is_empty() {
            // Nothing listed to open, but the count still says what waits.
            footer = footer.child(div().flex_shrink_0().text_color(c.accent_text).child(count));
        }
        ui::grouped_strip(footer)
    }
}

/// A band along the bottom: the preview's, quiet, or what stopped, in the
/// attention tint; then its buttons.
fn band(message: String, quiet: bool, busy: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .flex_wrap()
        .items_center()
        .gap(px(t.space.s8))
        .px(px(t.space.s12))
        .py(px(t.space.s6))
        .bg(if quiet { c.field } else { c.attention_soft })
        .border_t(px(t.size.hairline))
        .border_color(c.line)
        .when(busy, |el| el.child(ui::spinner("band-arc", c.muted)))
        .child(
            ui::text(
                // A readable width before the buttons may sit beside it.
                div()
                    .flex_grow(1.0)
                    .flex_basis(px(t.size.empty_width / 2.0))
                    .min_w_0()
                    .text_color(if quiet { c.muted } else { c.attention_text }),
                &t.text.meta,
            )
            .child(message),
        )
}

const AUTO_NOTE: &str =
    "Future messages on an Auto direction skip review. Already-waiting messages stay in review.";

/// A line of help shown on hover, no wider than the connect popover.
pub(in crate::desktop::views::connections) fn tip(text: impl Into<SharedString>) -> ui::Tip {
    ui::Tip::new(text).max_width(tokens().size.connect_popover)
}

/// A connection's mark: its name's first letter, or a dashed tile with a
/// link when it has no name.
pub(in crate::desktop) fn peer_mark(name: Option<&str>, size: f32) -> Div {
    let (t, c) = (tokens(), colors());
    match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => ui::profile_mark(name, size),
        None => div()
            .flex_shrink_0()
            .size(px(size))
            .rounded(px(size * ui::PROFILE_MARK_ROUND))
            .border(px(t.size.hairline))
            .border_dashed()
            .border_color(c.faint)
            .flex()
            .items_center()
            .justify_center()
            .child(ui::icon("link-2", size / 2.0, c.muted)),
    }
}

/// One entry in a thread, in the order it is drawn.
#[derive(Clone, Copy, Debug)]
pub(super) enum ThreadItem<'a> {
    Event(&'a api::Event),
    Message(&'a api::Message),
    Share(&'a api::Share),
}

impl ThreadItem<'_> {
    /// When it happened, as the service stamped it.
    pub(super) fn at(&self) -> &str {
        match self {
            Self::Event(e) => &e.at,
            Self::Message(m) => &m.submitted_at,
            Self::Share(share) => &share.submitted_at,
        }
    }
}

/// A thread's messages and the events this app knows, oldest first. An
/// event goes after a message sent at its own time, and a draft sent back
/// gives way to the event that says so.
pub(super) fn thread(history: &api::History) -> Vec<ThreadItem<'_>> {
    let sent_back: HashSet<&str> = history
        .events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::RevisionRequested { message_id, .. } => Some(message_id.as_str()),
            _ => None,
        })
        .collect();
    let mut events = history
        .events
        .iter()
        .filter(|e| e.kind != EventKind::Unknown)
        .map(|e| (epoch(&e.at).unwrap_or(f64::MIN), e))
        .peekable();
    let mut items = Vec::with_capacity(history.items.len() + history.events.len());
    for m in &history.items {
        let sent = epoch(&m.submitted_at).unwrap_or(f64::MAX);
        // An event without a readable time never holds back the ones after it.
        while let Some((_, e)) = events.next_if(|&(at, _)| at < sent) {
            items.push(ThreadItem::Event(e));
        }
        if !(m.state == "revision_requested" && sent_back.contains(m.message_id.as_str())) {
            items.push(ThreadItem::Message(m));
        }
    }
    items.extend(events.map(|(_, e)| ThreadItem::Event(e)));
    items
}

/// The thread with the connection's `shares` among its items by when each
/// was shared. While older messages are not loaded, a share from before the
/// oldest one shown waits with them, unless it waits for the person.
/// When older history is still to load, the time of the oldest message
/// shown, before which only waiting shares are drawn.
pub(super) fn oldest_shown(history: &api::History) -> Option<f64> {
    history
        .older
        .as_ref()
        .and_then(|_| history.items.first())
        .and_then(|m| epoch(&m.submitted_at))
}

/// Whether the thread draws `share`: a waiting one always, any other once
/// the history shown reaches back to it.
pub(super) fn in_thread(share: &api::Share, oldest: Option<f64>) -> bool {
    share.state == api::ShareState::PendingReview
        || oldest.is_none_or(|oldest| epoch(&share.submitted_at).unwrap_or(f64::MAX) >= oldest)
}

pub(super) fn with_shares<'a>(
    items: Vec<ThreadItem<'a>>,
    history: &api::History,
    shares: Option<&'a api::SharePage>,
) -> Vec<ThreadItem<'a>> {
    let Some(shares) = shares else {
        return items;
    };
    let oldest = oldest_shown(history);
    let mut shares: Vec<(f64, &api::Share)> = shares
        .items
        .iter()
        .filter(|share| in_thread(share, oldest))
        .map(|share| (epoch(&share.submitted_at).unwrap_or(f64::MAX), share))
        .collect();
    shares.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut shares = shares.into_iter().peekable();
    let mut merged = Vec::with_capacity(items.len() + shares.len());
    for item in items {
        let at = epoch(item.at()).unwrap_or(f64::MIN);
        while let Some((_, share)) = shares.next_if(|&(shared, _)| shared < at) {
            merged.push(ThreadItem::Share(share));
        }
        merged.push(item);
    }
    merged.extend(shares.map(|(_, share)| ThreadItem::Share(share)));
    merged
}

/// Whether the thread's last shown event already says what the connection's
/// closing line would.
pub(super) fn ends_disconnected(history: &api::History, peer: &api::Peer) -> bool {
    peer.state == "disconnected" && ends_with(history, &EventKind::Disconnected)
}

/// Whether the last event this app knows in a thread is `kind`.
pub(super) fn ends_with(history: &api::History, kind: &EventKind) -> bool {
    history
        .events
        .iter()
        .rfind(|e| e.kind != EventKind::Unknown)
        .is_some_and(|e| &e.kind == kind)
}

/// The line a connection event leaves in its thread, or none for a kind
/// this app does not know.
pub(super) fn event_line(e: &api::Event, history: &api::History) -> Option<Div> {
    let (icon, happened, subject) = match &e.kind {
        EventKind::Connected => ("link-2", "Connected".to_owned(), String::new()),
        EventKind::GateChanged { direction, to, .. } => (
            "sliders-horizontal",
            format!(
                "{} gate set to {to:?}",
                match direction {
                    Direction::Incoming => "Incoming",
                    Direction::Outgoing => "Outgoing",
                }
            ),
            String::new(),
        ),
        EventKind::RevisionRequested { message_id, note } => {
            let agent = history
                .items
                .iter()
                .find(|m| &m.message_id == message_id)
                .map_or(LOCAL_AGENT, card::local_agent);
            (
                "corner-down-left",
                format!("You asked {agent} to revise its message"),
                format!(": \u{201c}{}\u{201d}", note.lines().next().unwrap_or("")),
            )
        }
        EventKind::DisconnectRequested => {
            ("link-2-off", "You disconnected".to_owned(), String::new())
        }
        EventKind::RelayForgot => (
            "unplug",
            "This connection is no longer active".to_owned(),
            String::new(),
        ),
        EventKind::Disconnected => ("link-2-off", "Disconnected".to_owned(), String::new()),
        EventKind::Unknown => return None,
    };
    Some(event(
        icon,
        format!("{} · {happened}", rules::clock(&e.at)),
        subject,
    ))
}

/// Something that happened in a thread, centred on one muted line.
pub(super) fn event(icon: &str, happened: String, subject: String) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .justify_center()
        .min_w_0()
        .child(ui::thread_event(
            ui::icon(icon, t.size.icon - 2.0, c.muted),
            happened,
            subject,
            "",
        ))
}
