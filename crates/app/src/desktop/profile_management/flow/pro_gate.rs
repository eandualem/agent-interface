//! Another profile is part of Pro. When Agent Interface Core's plan allows one
//! profile, the name step says so before anything is typed, and its button
//! starts the browser sign-in. The name is kept while it runs, and the
//! profile is made as soon as Pro is on, with no second press. When the plan
//! wasn't known and Agent Interface Core refuses the profile for want of Pro, the
//! same step gains the note: never a red line, never a new screen.
use super::{Flow, Parts, Screen, Stalled, ui};
use crate::desktop::{
    design::{colors, tokens},
    name::NameField,
    pro,
};
use agent_interface_roster::pro::Feature;
use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, SharedString, Subscription, Window, div,
    prelude::*, px,
};

/// The profile held at the Pro gate, and what became of it.
pub(super) struct Gate {
    /// This flow's held action, in the app's Pro session.
    key: SharedString,
    /// The one-time code, for a sign-in the browser can't hand back.
    code: Entity<NameField>,
    /// The session's word that the held profile may be made, heard from the
    /// first hold: a flow that holds nothing makes no session.
    resume: Option<Subscription>,
    /// The held profile is being made now that Pro is on.
    creating: bool,
    /// Closed while its sign-in runs or its profile is made, the flow lets
    /// go of what it held, so the session isn't left waiting on it.
    _released: Subscription,
}

impl Gate {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Flow>) -> Self {
        let key: SharedString = format!("new-profile:{}", cx.entity_id()).into();
        Self {
            _released: cx.on_release({
                let key = key.clone();
                move |_, cx| pro::drop_held(|held| held == key.as_ref(), cx)
            }),
            key,
            code: pro::code_field(window, cx),
            resume: None,
            creating: false,
        }
    }

    /// Whether an input method is composing in the code's field.
    pub(super) fn composing(&self, cx: &App) -> bool {
        self.code.read(cx).composing()
    }
}

/// What stands in the name step's place, read out of the session.
pub(super) enum Shown {
    Creating,
    Waiting(String),
    Pasting {
        verifying: bool,
        refused: Option<SharedString>,
    },
    Failed(SharedString),
}

impl Flow {
    /// Whether making this profile waits for Pro: Agent Interface Core refused it,
    /// or its plan allows one profile, one is listed, and Pro isn't on. The
    /// first profile, made at first run or while none is listed, never does,
    /// and a request already sent or a profile already made goes on as it is.
    pub(super) fn needs_pro(&self, cx: &App) -> bool {
        if self.first || self.profile.is_some() || pro::read(cx).is_some_and(pro::Session::is_pro) {
            return false;
        }
        match self.stalled {
            Some(Stalled::NeedsPro) => true,
            None | Some(Stalled::Failed) => self.has_profiles && pro::one_profile(cx),
            Some(_) => false,
        }
    }

    /// Whether this flow's profile is held for after sign-in.
    fn held(&self, cx: &App) -> bool {
        pro::read(cx).is_some_and(|s| s.holds(&self.pro.key))
    }

    /// The sign-in for the held profile is starting: its button turns.
    pub(super) fn opening(&self, cx: &App) -> bool {
        self.held(cx) && pro::read(cx).is_some_and(|s| matches!(s.step, pro::Step::Starting))
    }

    fn typed(&self, cx: &App) -> String {
        self.name.read(cx).value().trim().to_owned()
    }

    /// Listens for the session's word that the held profile may be made.
    fn listen(&mut self, cx: &mut Context<Self>) -> Entity<pro::Session> {
        let session = pro::session(cx);
        if self.pro.resume.is_none() {
            let key = self.pro.key.clone();
            self.pro.resume = Some(cx.subscribe(
                &session,
                move |flow, session, pro::Resume(held), cx| {
                    if *held == key {
                        flow.resume_held(&session, cx);
                    }
                },
            ));
        }
        session
    }

    /// Claim your free month, or Sign in: holds the profile named and starts
    /// the browser sign-in.
    pub(super) fn claim(&mut self, cx: &mut Context<Self>) {
        let name = quoted(&self.typed(cx));
        let gate = pro::Gate::new(self.pro.key.clone(), Feature::SecondProfile).holding(
            format!("{name} is created as soon as you are signed in."),
            format!("Creating {name}\u{2026}"),
            format!("{name} is not created yet. The name is kept."),
            (format!("{name} is ready to create."), "Create profile"),
        );
        self.listen(cx).update(cx, |s, cx| {
            s.hold(gate, cx);
            s.start(cx);
        });
        cx.notify();
    }

    /// Agent Interface Core refused the profile for want of Pro: the plan is read
    /// again, so the note can say its offer.
    pub(super) fn refused_for_pro(&mut self, cx: &mut Context<Self>) {
        self.listen(cx).update(cx, |s, cx| s.refresh(cx));
    }

    /// Pro is on: the held profile is made.
    fn resume_held(&mut self, session: &Entity<pro::Session>, cx: &mut Context<Self>) {
        if self.stalled.is_some() && !matches!(self.stalled, Some(Stalled::NeedsPro)) {
            return;
        }
        session.update(cx, |s, cx| s.resuming(cx));
        self.stalled = None;
        self.pro.creating = true;
        self.create(cx);
        if !self.busy {
            self.settled(false, cx);
        }
    }

    /// Making the profile ended: what was held is let go. Refused for want
    /// of Pro once more, the step says so again.
    pub(super) fn settled(&mut self, made: bool, cx: &mut Context<Self>) {
        if !made {
            self.pro.creating = false;
        }
        if self.held(cx) {
            pro::session(cx).update(cx, |s, cx| s.release(cx));
        }
    }

    /// Cancel or Back while signing in, or the flow closed: the sign-in
    /// stops and the name is kept.
    pub(super) fn let_go(&mut self, cx: &mut Context<Self>) {
        pro::let_go(&self.pro.key, cx);
        cx.notify();
    }

    /// The tinted note on the name step: what needs Pro, and the offer.
    pub(super) fn pro_note(&self, cx: &App) -> Div {
        let (t, c) = (tokens(), colors());
        let offer = pro::read(cx)
            .and_then(pro::Session::status)
            .and_then(|s| s.offer.as_ref());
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
        .child(
            div()
                .pt(px(2.0))
                .child(ui::icon("sparkles", t.size.icon - 2.0, c.accent)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(pro::copy::note(Feature::SecondProfile, offer)),
        )
    }

    /// The button's label on the name step while the profile needs Pro.
    pub(super) fn pro_label(&self, cx: &App) -> &'static str {
        pro::start_label(pro::read(cx).and_then(pro::Session::status))
    }

    /// Under the button: when the profile is made, and what is kept.
    pub(super) fn pro_keep(&self, cx: &App) -> String {
        let typed = self.typed(cx);
        let when = if typed.is_empty() {
            "The profile is created as soon as you are signed in.".to_owned()
        } else {
            format!(
                "{} is created as soon as you are signed in.",
                quoted(&typed)
            )
        };
        format!("{when} {}", pro::copy::KEEP)
    }

    /// What the name step shows while its profile waits for Pro or is being
    /// made once Pro is on; `None` for the name step itself.
    pub(super) fn pro_shown(&self, cx: &App) -> Option<Shown> {
        if self.screen != Screen::Name {
            return None;
        }
        if self.pro.creating && self.busy {
            return Some(Shown::Creating);
        }
        if !self.held(cx) {
            return None;
        }
        match &pro::read(cx)?.step {
            pro::Step::Waiting(login) if login.pasting => Some(Shown::Pasting {
                verifying: login.verifying,
                refused: login.refused.clone(),
            }),
            pro::Step::Waiting(login) => Some(Shown::Waiting(login.url.clone())),
            pro::Step::Failed(reason) => Some(Shown::Failed(reason.clone())),
            _ => None,
        }
    }

    /// The one-time code's field.
    pub(super) fn code_focus(&self, cx: &App) -> FocusHandle {
        self.pro.code.read(cx).focus.clone()
    }

    /// Cancel and Back while the profile waits for Pro: the sign-in stops,
    /// and the name step has its name and the keys again.
    pub(super) fn back_to_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.let_go(cx);
        window.focus(&self.name.read(cx).focus.clone(), cx);
    }

    /// The screen of [`Self::pro_shown`].
    pub(super) fn pro_parts(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Parts> {
        let shown = self.pro_shown(cx)?;
        let typed = self.typed(cx);
        let name = quoted(&typed);
        Some(match shown {
            Shown::Creating => {
                let line = pro::read(cx)
                    .and_then(pro::Session::status)
                    .map(|status| match pro::copy::welcome(status) {
                        (title, line) if line.is_empty() => format!("{title}."),
                        (title, line) => format!("{title}. {line}"),
                    })
                    .unwrap_or_default();
                Parts {
                    key: "pro-creating",
                    title: format!("Creating {typed}\u{2026}").into(),
                    line: line.into(),
                    body: ui::setup_button(
                        "profile-flow-continue",
                        "Setting up the profile",
                        false,
                        true,
                    )
                    .into_any_element(),
                }
            }
            Shown::Waiting(url) => Parts {
                key: "pro-waiting",
                title: "Finish signing in".into(),
                line: format!(
                    "Your browser is open. {name} is created as soon as you are signed in."
                )
                .into(),
                body: self.waiting(url, cx),
            },
            Shown::Pasting { verifying, refused } => Parts {
                key: "pro-pasting",
                title: "Paste the one-time code".into(),
                line:
                    "The browser page shows a code when it can\u{2019}t hand the sign-in back to \
                       this app."
                        .into(),
                body: self.pasting(verifying, refused, window, cx),
            },
            Shown::Failed(reason) => Parts {
                key: "pro-failed",
                title: "Sign-in didn\u{2019}t finish".into(),
                line: format!("{name} is not created yet. The name is kept.").into(),
                body: self.failed(reason, cx),
            },
        })
    }

    fn waiting(&mut self, url: String, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let code = self.pro.code.clone();
        column()
            .child(
                ui::text(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(t.space.s8))
                        .text_color(c.muted),
                    &t.text.body,
                )
                .child(ui::spinner("profile-flow-pro-wait", c.accent))
                .child("Finish signing in in your browser\u{2026}"),
            )
            .child(
                div().pt(px(t.space.s20)).child(
                    ui::button(
                        "profile-flow-pro-open",
                        "Open browser again",
                        ui::Button::Secondary,
                    )
                    .w_full()
                    .h(px(t.size.setup_control))
                    .justify_center()
                    .on_click(move |_, _, cx| cx.open_url(&url)),
                ),
            )
            .child(
                actions()
                    .child(
                        ui::text_action("profile-flow-pro-paste", "Paste a one-time code")
                            .on_click(cx.listener(move |_, _, window, cx| {
                                pro::session(cx).update(cx, |s, cx| s.paste(true, cx));
                                // The field the code goes in takes the keys.
                                window.focus(&code.read(cx).focus.clone(), cx);
                            })),
                    )
                    .child(cancel(cx)),
            )
            .into_any_element()
    }

    fn pasting(
        &mut self,
        verifying: bool,
        refused: Option<SharedString>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let code = self.pro.code.clone();
        let filled = !code.read(cx).value().trim().is_empty();
        column()
            .child(
                ui::setup_field(code.read(cx).focus.is_focused(window))
                    .child(div().flex_1().min_w_0().child(code.clone())),
            )
            .child(
                div().pt(px(t.space.s12)).child(
                    ui::setup_button(
                        "profile-flow-pro-verify",
                        if verifying {
                            "Verifying\u{2026}"
                        } else {
                            "Verify"
                        },
                        filled,
                        verifying,
                    )
                    .on_click(move |_, _, cx| {
                        let code = code.clone();
                        pro::session(cx).update(cx, |s, cx| s.complete(&code, cx));
                    }),
                ),
            )
            .children(refused.map(|why| {
                div().pt(px(t.space.s10)).child(
                    ui::text(
                        div().w_full().text_center().text_color(c.attention_text),
                        &t.text.meta,
                    )
                    .child(why),
                )
            }))
            .child(
                actions()
                    .when(!verifying, |el| {
                        el.child(
                            ui::text_action("profile-flow-pro-back", "Back to waiting").on_click(
                                |_, _, cx| pro::session(cx).update(cx, |s, cx| s.paste(false, cx)),
                            ),
                        )
                    })
                    .child(cancel(cx)),
            )
            .into_any_element()
    }

    fn failed(&mut self, reason: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        column()
            .child(
                ui::setup_button("profile-flow-pro-retry", "Try again", true, false).on_click(
                    |_, _, cx| {
                        pro::session(cx).update(cx, |s, cx| {
                            s.cancel(cx);
                            s.start(cx);
                        })
                    },
                ),
            )
            .child(
                div().pt(px(t.space.s10)).child(
                    ui::text(
                        div().w_full().text_center().text_color(c.attention_text),
                        &t.text.meta,
                    )
                    .child(reason),
                ),
            )
            .child(
                actions()
                    .child(ui::text_action("profile-flow-pro-cancel", "Back").on_click(
                        cx.listener(|flow, _, window, cx| flow.back_to_name(window, cx)),
                    )),
            )
            .into_any_element()
    }
}

/// A name as the screens quote it.
fn quoted(name: &str) -> String {
    format!("\u{201c}{name}\u{201d}")
}

fn column() -> Div {
    div().w_full().flex().flex_col()
}

/// The quiet actions under a screen's button, centred.
fn actions() -> Div {
    let t = tokens();
    div()
        .pt(px(t.space.s12))
        .flex()
        .justify_center()
        .gap(px(t.space.s8))
}

/// Cancel while signing in: back to the name step, the name kept.
fn cancel(cx: &mut Context<Flow>) -> gpui::Stateful<Div> {
    ui::text_action("profile-flow-pro-cancel", "Cancel")
        .on_click(cx.listener(|flow, _, window, cx| flow.back_to_name(window, cx)))
}
