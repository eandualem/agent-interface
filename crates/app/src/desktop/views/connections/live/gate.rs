//! Connections are part of Pro. A Free person's request is held while they
//! sign in, from the connect popover, and goes once Agent Interface Core reports
//! Pro on, with no second press. The held request lives in the app's Pro
//! session, in memory only; this pane keeps the name it carries.
use super::*;
use crate::desktop::{name::NameField, pro};
use agent_interface_roster::pro::{Feature, Plan};
use gpui::{AnyElement, App};

/// A request held at the Pro gate, and what became of it.
pub(in crate::desktop::views::connections) struct ProGate {
    /// This pane's part of a held request's key, so one pane sends it.
    prefix: String,
    /// The one-time code, for a sign-in the browser can't hand back.
    code: Entity<NameField>,
    /// The name the held request carries.
    name: Option<String>,
    /// The held request going now that Pro is on: its profile's ID.
    resuming: Option<String>,
    /// Whom the request that went once Pro was on went to, said in the
    /// popover until Done.
    pub(in crate::desktop::views::connections) sent: Option<String>,
    /// The session's word that a held request may go, heard from the first
    /// request held: a pane that holds none makes no session.
    resume: Option<Subscription>,
    /// Closed while a held request's sign-in runs or it goes, the pane lets
    /// go of it, so the session isn't left waiting on it.
    _released: Subscription,
}

impl ProGate {
    pub(in crate::desktop::views::connections) fn new(
        window: &mut Window,
        cx: &mut Context<Pane>,
    ) -> Self {
        let prefix = format!("connect:{}:", cx.entity_id());
        Self {
            _released: cx.on_release({
                let prefix = prefix.clone();
                move |_, cx| pro::drop_held(|held| held.starts_with(&prefix), cx)
            }),
            prefix,
            code: pro::code_field(window, cx),
            name: None,
            resuming: None,
            sent: None,
            resume: None,
        }
    }
}

impl Pane {
    /// The profile whose request this pane holds for after sign-in.
    pub(in crate::desktop::views::connections) fn held(&self, cx: &App) -> Option<String> {
        let pending = pro::read(cx)?.pending.as_ref()?;
        let id = pending.key.strip_prefix(self.gate.prefix.as_str())?;
        (!id.is_empty()).then(|| id.to_owned())
    }

    /// The name the held request carries.
    pub(in crate::desktop::views::connections) fn held_name(&self) -> Option<&str> {
        self.gate.name.as_deref()
    }

    /// The sign-in for a held request is under way, or its request is going.
    pub(in crate::desktop::views::connections) fn held_busy(&self, cx: &App) -> bool {
        self.held(cx).is_some()
            && pro::read(cx)
                .is_some_and(|s| s.signing_in() || matches!(s.step, pro::Step::Resuming))
    }

    /// Holds `gate`'s request in the session, listening for its word that
    /// it may go.
    fn hold(&mut self, gate: pro::Gate, cx: &mut Context<Self>) -> Entity<pro::Session> {
        let session = pro::session(cx);
        if self.gate.resume.is_none() {
            self.gate.resume = Some(cx.subscribe(
                &session,
                |pane, session, pro::Resume(key), cx| {
                    if let Some(id) = key.strip_prefix(pane.gate.prefix.as_str()) {
                        pane.resume_held(id.to_owned(), &session, cx);
                    }
                },
            ));
        }
        session.update(cx, |s, cx| s.hold(gate, cx));
        session
    }

    /// The gate a request to `id`, named `name`, waits at.
    fn connect_gate(&self, id: &str, name: Option<&str>) -> pro::Gate {
        let shown = rules::display_name(name);
        pro::Gate::new(format!("{}{id}", self.gate.prefix), Feature::Connections).holding(
            format!("Your request to {shown} is sent as soon as you are signed in with Pro."),
            format!("Sending your request to {shown}\u{2026}"),
            format!("Your request to {shown} is still here."),
            (
                format!("Your request to {shown} is ready to send."),
                "Send request",
            ),
        )
    }

    /// Claim your free month, or Sign in: holds the request typed and starts
    /// the browser sign-in.
    pub(in crate::desktop::views::connections) fn claim(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
    ) {
        let name = self.typed_name(cx);
        let gate = self.connect_gate(&id, name.as_deref());
        self.gate.name = name;
        self.gate.sent = None;
        self.hold(gate, cx).update(cx, |s, cx| s.start(cx));
        cx.notify();
    }

    /// Agent Interface Core refused a request for want of Pro, which the plan read
    /// had not said: it is held, and the popover offers Pro.
    pub(super) fn refused_for_pro(&mut self, id: &str, cx: &mut Context<Self>) {
        let name = self.typed_name(cx);
        let gate = self.connect_gate(id, name.as_deref());
        self.gate.name = name;
        self.hold(gate, cx).update(cx, |s, cx| s.refresh(cx));
    }

    /// Lets go of the held request: Not now.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        self.gate.name = None;
        pro::session(cx).update(cx, |s, cx| s.release(cx));
    }

    /// Pro is on: the held request goes while its popover is open. Closed
    /// meanwhile, or unable to go now, it waits one click away.
    fn resume_held(&mut self, id: String, session: &Entity<pro::Session>, cx: &mut Context<Self>) {
        // Held from a card before any ID was typed: nothing to send.
        if id.is_empty() {
            session.update(cx, |s, cx| s.release(cx));
            return;
        }
        let name = self.gate.name.clone().or_else(|| self.typed_name(cx));
        self.gate.name.clone_from(&name);
        if !self.connecting() {
            return;
        }
        self.gate.resuming = Some(id.clone());
        self.change(Change::Invite(id.clone(), name), cx);
        if self.preview.is_some() {
            // The preview's records change at once.
            self.resumed(&id, Ok(()), cx);
            self.live.form = Some(Form::Connect);
        } else if self.sending_request() {
            session.update(cx, |s, cx| s.resuming(cx));
        } else {
            self.gate.resuming = None;
        }
    }

    /// A request ended: if it was the held one, the session hears how. A
    /// refusal for want of Pro keeps it held; any other failure lets it go,
    /// for the popover to say why as for any request. Whether it was.
    pub(super) fn resumed(
        &mut self,
        id: &str,
        result: Result<(), Option<String>>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.gate.resuming.as_deref() != Some(id) {
            return false;
        }
        self.gate.resuming = None;
        let session = pro::session(cx);
        match result {
            Ok(()) => {
                self.gate.sent = Some(rules::display_name(self.gate.name.as_deref()).to_owned());
                self.gate.name = None;
                session.update(cx, |s, cx| s.resumed(Ok(()), cx));
            }
            Err(Some(reason)) => session.update(cx, |s, cx| s.resumed(Err(reason), cx)),
            Err(None) => {
                self.gate.name = None;
                session.update(cx, |s, cx| s.release(cx));
            }
        }
        true
    }

    /// The popover closed: a request already sent is no longer said.
    pub(super) fn close_gate(&mut self) {
        self.gate.sent = None;
    }

    /// The held request's state, as the Pro card draws it inline in the
    /// popover: waiting, pasting a code, failed, going or one click away.
    pub(in crate::desktop::views::connections) fn held_card(
        &self,
        id: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let gate = self.connect_gate(id, self.gate.name.as_deref());
        let actions = pro::Actions {
            not_now: Some(pro::hook(cx, |pane, cx| {
                pane.let_go(cx);
                pane.close_connect(cx);
            })),
            resume: Some({
                let id = id.to_owned();
                pro::hook(cx, move |pane, cx| {
                    let session = pro::session(cx);
                    pane.resume_held(id.clone(), &session, cx);
                })
            }),
            inline: true,
            ..Default::default()
        };
        pro::card(&gate, &self.gate.code, &actions, window, cx)
    }

    /// The popover once the held request went: to whom, and the plan now.
    pub(in crate::desktop::views::connections) fn sent_note(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let to = self.gate.sent.clone()?;
        let (t, c) = (tokens(), colors());
        let plan = pro::read(cx).and_then(pro::Session::status).map(|status| {
            let until = status.expires_at.as_deref().map(pro::copy::day);
            // A Founding Member who pays for Pro has the free month behind them.
            let free = status.plan == Plan::ProTrial && status.founding_member == Some(true);
            match (free, until) {
                (true, Some(until)) => {
                    format!("You are a Founding Member. Your first month is free, until {until}.")
                }
                (true, None) => "You are a Founding Member. Your first month is free.".into(),
                _ => pro::copy::welcome(status).1,
            }
        });
        let done = ui::button("connect-sent-done", "Done", ui::Button::Secondary).on_click(
            cx.listener(|pane, _, window, cx| {
                pane.close_connect(cx);
                pane.focus_after_connect(window, cx);
            }),
        );
        let details = ui::text_action("connect-sent-details", "Plan details")
            .on_click(|_, _, cx| crate::desktop::settings_window::show_pro(cx));
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s12))
                .child(pro::head("check", c.ok, format!("Request sent to {to}")))
                .child(pro::line(
                    "They will see it the next time they open Connections. You will find it here \
                     under Waiting.",
                ))
                .children(plan.filter(|p| !p.is_empty()).map(|plan| {
                    ui::text(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(t.space.s6))
                            .pt(px(t.space.s10))
                            .border_t(px(t.size.hairline))
                            .border_color(c.line)
                            .text_color(c.muted),
                        &t.text.meta,
                    )
                    .child(ui::icon("sparkles", t.size.icon - 2.0, c.accent))
                    .child(div().flex_1().min_w_0().child(plan))
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(done)
                        .child(details),
                ),
        )
    }

    /// For a person on Free, before anything is pressed: the tinted note,
    /// the one button that starts Pro and the request with it, and what is
    /// kept. `id` is the profile to ask, once its ID is valid.
    pub(in crate::desktop::views::connections) fn free_offer(
        &self,
        id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (pro::Phase::Free, status) = pro::without(cx)? else {
            return None;
        };
        let (t, c) = (tokens(), colors());
        let note = pro::copy::note(Feature::Connections, status.offer.as_ref());
        let label = pro::start_label(Some(status));
        let start = |button: gpui::Stateful<Div>| match id.clone() {
            Some(id) => button
                .focusable()
                .tab_stop(true)
                .on_click(cx.listener(move |pane, _, _, cx| pane.claim(id.clone(), cx))),
            None => button,
        };
        let claim = start(ui::button_if(
            id.is_some(),
            "live-submit",
            label,
            ui::Button::Primary,
        ))
        .when(id.is_none(), |el| el.border_color(c.menu_line));
        let sign_in = start(ui::text_action_if(
            id.is_some(),
            "connect-sign-in",
            "Sign in",
        ))
        .when(id.is_none(), |el| el.opacity(0.35));
        let not_now = ui::text_action("connect-not-now", "Not now").on_click(cx.listener(
            |pane, _, window, cx| {
                pane.close_connect(cx);
                pane.focus_after_connect(window, cx);
            },
        ));
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s12))
                .child(
                    ui::text(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(t.space.s8))
                            .px(px(t.space.s10))
                            .py(px(t.space.s8))
                            .rounded(px(t.radius.row))
                            .bg(c.accent_soft)
                            .text_color(c.text),
                        &t.text.body,
                    )
                    .child(div().pt(px(2.0)).child(ui::icon(
                        "sparkles",
                        t.size.icon - 2.0,
                        c.accent,
                    )))
                    .child(div().flex_1().min_w_0().child(note)),
                )
                .child(div().flex().child(claim))
                .child(
                    ui::text(div().text_color(c.muted), &t.text.meta).child(format!(
                        "Your request is sent as soon as you are signed in with Pro. {}",
                        pro::copy::KEEP
                    )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(sign_in)
                        .child(not_now),
                ),
        )
    }

    /// Under an empty list, for a person on Free: Connections are part of
    /// Pro, and Agent Interface Core's offer.
    pub(in crate::desktop::views::connections) fn free_line(&self, cx: &App) -> Option<Div> {
        let (pro::Phase::Free, status) = pro::without(cx)? else {
            return None;
        };
        let (t, c) = (tokens(), colors());
        let line = pro::copy::invitation(Feature::Connections, status.offer.as_ref());
        // The offer itself in the accent, as on the board.
        let highlights: Vec<_> = line
            .find("the first month free")
            .map(|at| {
                let style = gpui::HighlightStyle {
                    color: Some(c.accent_text.into()),
                    ..Default::default()
                };
                (at..at + "the first month free".len(), style)
            })
            .into_iter()
            .collect();
        Some(
            ui::text(div().max_w_full().text_color(c.muted), &t.text.meta)
                .child(gpui::StyledText::new(line).with_highlights(highlights)),
        )
    }

    /// For a person without Pro whom no offer stands for (sign-up closed,
    /// or Pro ended): the Pro card, in place of the request's button.
    pub(in crate::desktop::views::connections) fn plan_card(
        &self,
        id: Option<&str>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (phase, _) = pro::without(cx)?;
        if phase == pro::Phase::Free {
            return None;
        }
        let gate = self.connect_gate(id.unwrap_or_default(), self.typed_name(cx).as_deref());
        let actions = pro::Actions {
            inline: true,
            ..Default::default()
        };
        pro::card(&gate, &self.gate.code, &actions, window, cx)
    }
}
