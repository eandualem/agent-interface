//! The Pro card: one card wherever Pro is reached for, inline, in a popover
//! or as a setup screen's body. It holds what the person was doing, starts
//! the browser sign-in right there, and shows the session's every state.
use super::{Load, Phase, Session, Step, copy, phase, renew_label, session, start_label};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    name::NameField,
};
use agent_interface_roster::pro::{Feature, Status};
use gpui::{
    AnyElement, App, Div, Entity, Rgba, SharedString, Stateful, Window, div, prelude::*, px,
};
use std::rc::Rc;

/// A Pro gate: the feature reached for and the action held for after sign-in.
#[derive(Clone)]
pub(in crate::desktop) struct Gate {
    /// The holding surface's own name for the action, such as the ID a
    /// request goes to.
    pub key: SharedString,
    pub feature: Feature,
    pub title: SharedString,
    pub line: SharedString,
    /// While waiting: "Your request to Mira is sent as soon as you are signed in."
    pub held: Option<SharedString>,
    /// While it runs: "Sending your request to Mira…"
    pub resuming: Option<SharedString>,
    /// After a failure: "Your request to Mira is still here."
    pub kept: Option<SharedString>,
    /// One click away: the sentence and its button.
    pub ready: Option<(SharedString, SharedString)>,
}

impl Gate {
    /// A gate on `feature` in its own words, holding nothing yet.
    pub fn new(key: impl Into<SharedString>, feature: Feature) -> Self {
        let topic = copy::topic(feature);
        Self {
            key: key.into(),
            feature,
            title: topic.title.into(),
            line: topic.line.into(),
            held: None,
            resuming: None,
            kept: None,
            ready: None,
        }
    }

    /// The same gate, holding an action described in its four states.
    pub fn holding(
        mut self,
        held: impl Into<SharedString>,
        resuming: impl Into<SharedString>,
        kept: impl Into<SharedString>,
        ready: (impl Into<SharedString>, impl Into<SharedString>),
    ) -> Self {
        self.held = Some(held.into());
        self.resuming = Some(resuming.into());
        self.kept = Some(kept.into());
        self.ready = Some((ready.0.into(), ready.1.into()));
        self
    }
}

/// A host's answer to one of the card's buttons.
pub(in crate::desktop) type Hook = Rc<dyn Fn(&mut Window, &mut App)>;

/// What the host does for the card's quiet actions.
#[derive(Clone, Default)]
pub(in crate::desktop) struct Actions {
    /// Not now: the host closes its popover or goes back.
    pub not_now: Option<Hook>,
    /// One click away: the host runs its held action itself.
    pub resume: Option<Hook>,
    /// The host's own surface is the card, as a popover is: no border of
    /// its own.
    pub inline: bool,
    /// The way on without Pro, such as "Use Main instead": in place of Plan
    /// details on the ended card.
    pub instead: Option<(SharedString, Hook)>,
}

/// The `Pro` tag, for people without Pro: on the view title or the control
/// that begins the Pro-only action, once per surface.
pub(in crate::desktop) fn tag(cx: &App) -> Option<Div> {
    let session = super::read(cx)?;
    if session.is_pro() || session.status().is_none() {
        return None;
    }
    let (t, c) = (tokens(), colors());
    Some(
        ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s4))
                .h(px(t.size.chip))
                .px(px(t.space.s6))
                .rounded(px(t.radius.key))
                .bg(c.accent_soft)
                .text_color(c.accent_text)
                .font_weight(gpui::FontWeight::MEDIUM),
            &t.text.meta,
        )
        .child(ui::icon("sparkles", t.size.icon - 3.0, c.accent_text))
        .child("Pro"),
    )
}

/// The card's border in Pro moments: the accent, faint.
fn pro_line(c: &crate::desktop::design::Colors) -> Rgba {
    // Lighter on a light ground, as the token table says.
    let light = c.ground.r + c.ground.g + c.ground.b > 1.5;
    Rgba {
        a: if light { 0.24 } else { 0.28 },
        ..c.accent
    }
}

/// The card for `gate`, as the session stands; `None` while Pro is on and
/// nothing of this gate's is under way, when the host shows its own content.
pub(in crate::desktop) fn card(
    gate: &Gate,
    code: &Entity<NameField>,
    actions: &Actions,
    window: &Window,
    cx: &App,
) -> Option<AnyElement> {
    let session = super::read(cx)?;
    let mine = session.holds(&gate.key);
    let status = match &session.load {
        Load::Loading => {
            return Some(bare(
                frame(Tone::Neutral).child(note("Reading the plan…")),
                actions,
            ));
        }
        Load::Absent => return Some(bare(absent(gate), actions)),
        Load::Failed {
            reason,
            unreachable: is_unreachable,
        } => {
            return Some(bare(
                unreachable(reason, *is_unreachable, gate, mine),
                actions,
            ));
        }
        Load::Ready(status) => status,
    };
    let body = match &session.step {
        Step::Starting | Step::Waiting(_) => sign_in(session, gate, mine, code, window, cx),
        Step::Resuming if mine => resuming(status, gate),
        Step::Ready if mine => ready(status, gate, actions),
        Step::Failed(reason) if mine || session.pending.is_none() => {
            failed(reason.clone(), gate.kept.clone().filter(|_| mine))
        }
        _ => match phase(status) {
            Phase::On | Phase::Ending => return None,
            Phase::Closed => closed(gate),
            Phase::Ended => ended(status, gate, actions),
            Phase::Free => invite(status, gate, actions),
        },
    };
    Some(bare(body, actions))
}

/// `card` as drawn: inline, its host's surface is its frame.
fn bare(card: Div, actions: &Actions) -> AnyElement {
    if !actions.inline {
        return card.into_any();
    }
    card.p_0()
        .border_0()
        .bg(gpui::transparent_black())
        .max_w_full()
        .into_any()
}

#[derive(Clone, Copy)]
pub(in crate::desktop) enum Tone {
    /// Amber: Pro on offer.
    Pro,
    /// Neutral: closed, not installed, unreachable or locked.
    Neutral,
}

pub(in crate::desktop) fn frame(tone: Tone) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(t.size.setup_column))
        .p(px(t.space.s14))
        .gap(px(t.space.s10))
        .rounded(px(t.radius.popover))
        .bg(c.field)
        .border(px(t.size.hairline))
        .border_color(match tone {
            Tone::Pro => pro_line(c),
            Tone::Neutral => c.line_strong,
        })
}

pub(in crate::desktop) fn head(icon: &str, color: Rgba, title: impl Into<SharedString>) -> Div {
    let t = tokens();
    ui::text(
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s8))
            .text_color(colors().text),
        &t.text.card_title,
    )
    .child(div().pt(px(1.0)).child(ui::icon(icon, t.size.icon, color)))
    .child(div().flex_1().min_w_0().child(title.into()))
}

pub(in crate::desktop) fn line(text: impl Into<SharedString>) -> Div {
    let t = tokens();
    ui::text(div().text_color(colors().text_2), &t.text.body).child(text.into())
}

fn note(text: impl Into<SharedString>) -> Div {
    let t = tokens();
    ui::text(div().text_color(colors().muted), &t.text.meta).child(text.into())
}

/// The one coral line: why a sign-in failed.
fn reason(text: impl Into<SharedString>) -> Div {
    let t = tokens();
    ui::text(div().text_color(colors().attention_text), &t.text.body).child(text.into())
}

fn row() -> Div {
    let t = tokens();
    div().flex().flex_wrap().items_center().gap(px(t.space.s8))
}

/// The keep line under a hairline: what stays when Pro ends.
pub(in crate::desktop) fn keep(text: &'static str) -> Div {
    let t = tokens();
    note(text)
        .pt(px(t.space.s10))
        .border_t(px(t.size.hairline))
        .border_color(colors().line)
}

fn primary(id: &str, label: impl Into<SharedString>) -> Stateful<Div> {
    ui::button(
        SharedString::from(id.to_owned()),
        label,
        ui::Button::Primary,
    )
}

fn quiet(id: &str, label: &'static str) -> Stateful<Div> {
    ui::text_action(SharedString::from(id.to_owned()), label)
}

/// Verify, beside the field `code` is typed in: off while that is empty.
pub(super) fn verify(
    id: &'static str,
    code: &Entity<NameField>,
    verifying: bool,
    cx: &App,
) -> Stateful<Div> {
    if verifying {
        return ui::busy_button(id, "Verifying…");
    }
    let filled = !code.read(cx).value().trim().is_empty();
    let code = code.clone();
    ui::button_if(filled, id, "Verify", ui::Button::Primary)
        // It lies on a card, a popover or the strip's tint, and an edge made
        // of the text shows on all three.
        .when(!filled, |el| el.border_color(ui::rule_strong()))
        .debug_selector(move || id.into())
        .on_click(move |_, _, cx| {
            session(cx).update(cx, |s, cx| s.complete(&code, cx));
        })
}

/// Holds `gate`, then starts the browser sign-in.
fn start(gate: &Gate) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    let gate = gate.clone();
    move |_, _, cx| {
        let session = session(cx);
        session.update(cx, |s, cx| {
            s.hold(gate.clone(), cx);
            s.start(cx);
        });
    }
}

pub(super) fn with_session(
    act: impl Fn(&mut Session, &mut gpui::Context<Session>) + 'static,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    move |_, _, cx| {
        let session = session(cx);
        session.update(cx, |s, cx| act(s, cx));
    }
}

/// The offer Agent Interface Core reports: a tinted block with its count while a
/// dated offer runs, one plain line otherwise, nothing while it is unknown.
pub(in crate::desktop) fn offer(status: &Status) -> Option<Div> {
    let offer = status.offer.as_ref()?;
    let (t, c) = (tokens(), colors());
    let Some((headline, left)) = copy::offer_head(offer) else {
        return Some(line(copy::offer_line(offer)));
    };
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .p(px(t.space.s10))
            .rounded(px(t.radius.row))
            .bg(c.accent_soft)
            .child(
                ui::text(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .text_color(c.accent_text)
                        .font_weight(gpui::FontWeight::MEDIUM),
                    &t.text.body,
                )
                .child(ui::icon("sparkles", t.size.icon - 2.0, c.accent_text))
                .child(div().flex_1().min_w_0().child(headline))
                .children(
                    left.map(|left| ui::text(div().flex_shrink_0(), &t.text.meta).child(left)),
                ),
            )
            .child(line(copy::offer_line(offer))),
    )
}

/// 01: Free, the invitation.
fn invite(status: &Status, gate: &Gate, actions: &Actions) -> Div {
    let c = colors();
    let mut buttons = row()
        .child(primary("pro-card-start", start_label(Some(status))).on_click(start(gate)))
        .child(quiet("pro-card-sign-in", "Sign in").on_click(start(gate)));
    if let Some(not_now) = actions.not_now.clone() {
        buttons = buttons
            .child(quiet("pro-card-not-now", "Not now").on_click(move |_, w, cx| not_now(w, cx)));
    }
    frame(Tone::Pro)
        .child(head("sparkles", c.accent, gate.title.clone()))
        .child(line(gate.line.clone()))
        .children(offer(status))
        .child(buttons)
        .child(keep(copy::KEEP))
}

/// 02 to 05: starting, waiting for the browser, pasting and verifying a code.
pub(in crate::desktop) fn sign_in(
    session: &Session,
    gate: &Gate,
    mine: bool,
    code: &Entity<NameField>,
    window: &Window,
    cx: &App,
) -> Div {
    let (t, c) = (tokens(), colors());
    let Step::Waiting(login) = &session.step else {
        // 02: the invitation stays, its button busy.
        let mut card = frame(Tone::Pro)
            .child(head("sparkles", c.accent, gate.title.clone()))
            .child(line(gate.line.clone()));
        if let Some(status) = session.status() {
            card = card.children(offer(status));
        }
        return card
            .child(row().child(ui::busy_button("pro-card-start", "Opening browser…")))
            .child(keep(copy::KEEP));
    };
    if login.pasting {
        let focused = code.read(cx).focus.is_focused(window);
        let verify = verify("pro-card-verify", code, login.verifying, cx);
        // While the code is checked, neither goes back nor cancels.
        let mut buttons = row();
        if !login.verifying {
            buttons = buttons
                .child(
                    quiet("pro-card-back", "Back to waiting")
                        .on_click(with_session(|s, cx| s.paste(false, cx))),
                )
                .child(quiet("pro-card-cancel", "Cancel").on_click(with_session(Session::cancel)));
        }
        return frame(Tone::Pro)
            .child(head("sparkles", c.accent, "Paste the one-time code"))
            .child(line(
                "The browser page shows a code when it can't hand the sign-in back to this app.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(
                        ui::setup_field(focused)
                            .flex_1()
                            .min_w_0()
                            .child(code.clone()),
                    )
                    .child(verify),
            )
            .children(login.refused.clone().map(reason))
            .child(buttons);
    }
    let held = gate
        .held
        .clone()
        .filter(|_| mine)
        .unwrap_or_else(|| "This updates by itself when you are signed in.".into());
    let url = login.url.clone();
    frame(Tone::Pro)
        .child(head(
            "sparkles",
            c.accent,
            "Finish signing in in your browser…",
        ))
        .child(line(format!("{held} You can keep working meanwhile.")))
        .child(
            row()
                .child(
                    ui::button("pro-card-open", "Open browser again", ui::Button::Secondary)
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
                .child(quiet("pro-card-paste", "Paste a one-time code").on_click({
                    let code = code.clone();
                    move |_, window, cx| {
                        super::session(cx).update(cx, |s, cx| s.paste(true, cx));
                        // The field the code goes in takes the keys.
                        window.focus(&code.read(cx).focus.clone(), cx);
                    }
                }))
                .child(quiet("pro-card-cancel", "Cancel").on_click(with_session(Session::cancel))),
        )
        .gap(px(t.space.s10))
}

/// 06: signed in, the held action runs.
fn resuming(status: &Status, gate: &Gate) -> Div {
    let c = colors();
    let (title, welcome) = copy::welcome(status);
    frame(Tone::Pro)
        .child(head("sparkles", c.accent, title))
        .children((!welcome.is_empty()).then(|| line(welcome)))
        .children(gate.resuming.clone().map(|text| {
            row()
                .child(ui::spinner("pro-card-resuming", c.accent))
                .child(line(text))
        }))
}

/// 07: signed in, the held action one click away.
fn ready(status: &Status, gate: &Gate, actions: &Actions) -> Div {
    let c = colors();
    let (title, welcome) = copy::welcome(status);
    let (sentence, label) = gate
        .ready
        .clone()
        .unwrap_or_else(|| ("".into(), "Continue".into()));
    let mut buttons = row();
    if let Some(resume) = actions.resume.clone() {
        buttons = buttons
            .child(primary("pro-card-resume", label).on_click(move |_, w, cx| resume(w, cx)));
    }
    buttons = buttons
        .child(quiet("pro-card-not-now", "Not now").on_click(with_session(Session::release)));
    frame(Tone::Pro)
        .child(head("sparkles", c.accent, title))
        .child(line(format!("{welcome} {sentence}").trim().to_owned()))
        .child(buttons)
}

/// 08: the sign-in did not finish; the card and button stay amber.
pub(in crate::desktop) fn failed(why: SharedString, kept: Option<SharedString>) -> Div {
    let c = colors();
    frame(Tone::Pro)
        .child(head("sparkles", c.accent, "Sign-in didn't finish"))
        .child(reason(why))
        .children(kept.map(line))
        .child(
            row()
                .child(
                    primary("pro-card-retry", "Try again").on_click(with_session(|s, cx| {
                        s.cancel(cx);
                        s.start(cx);
                    })),
                )
                .child(quiet("pro-card-cancel", "Cancel").on_click(with_session(Session::cancel))),
        )
}

/// 09: sign-up isn't open: neutral, nothing to press in vain.
fn closed(gate: &Gate) -> Div {
    let c = colors();
    let feature = gate
        .title
        .trim_end_matches(" is part of Pro")
        .trim_end_matches(" are part of Pro");
    frame(Tone::Neutral)
        .child(head("sparkles", c.muted, "Pro sign-up isn't open yet"))
        .child(line(format!(
            "{feature} open with Pro. Everything else in your profile works as it does now."
        )))
        .child(
            row()
                .child(
                    ui::button("pro-card-check", "Check again", ui::Button::Secondary)
                        .on_click(with_session(Session::refresh)),
                )
                .child(quiet("pro-card-sign-in", "Sign in").on_click(start(gate))),
        )
}

/// 10: no Agent Interface Core on this machine.
fn absent(_gate: &Gate) -> Div {
    let c = colors();
    frame(Tone::Neutral)
        .child(head("package", c.muted, "Pro needs Agent Interface Core"))
        .child(line(
            "Agent Interface Core keeps the plan and runs Connections. It isn't installed on this machine.",
        ))
        .child(
            row().child(
                ui::button("pro-card-check", "Check again", ui::Button::Secondary)
                    .on_click(with_session(Session::refresh)),
            ),
        )
}

/// 11: the plan could not be read: a real failure, coral icon only.
fn unreachable(reason: &str, is_unreachable: bool, gate: &Gate, mine: bool) -> Div {
    let c = colors();
    let kept = gate.kept.clone().filter(|_| mine);
    let title = if is_unreachable {
        "Can't reach Agent Interface Core"
    } else {
        "Couldn't read the Pro plan"
    };
    frame(Tone::Neutral)
        .child(head("link-2-off", c.attention, title))
        .child(line(match kept {
            Some(kept) => format!("{reason} {kept}"),
            None => reason.to_owned(),
        }))
        .child(
            row().child(
                ui::button("pro-card-check", "Check again", ui::Button::Secondary)
                    .on_click(with_session(Session::refresh)),
            ),
        )
}

/// 12: Pro ended, for the person coming back. A locked profile reached for
/// is named in the title, and the day Pro ended leads its line.
fn ended(status: &Status, gate: &Gate, actions: &Actions) -> Div {
    let c = colors();
    let ended = status.expires_at.as_deref().map_or_else(
        || "Pro ended".to_owned(),
        |at| format!("Pro ended on {}", copy::day(at)),
    );
    let (title, body) = match gate.feature {
        Feature::InactiveProfile => (gate.title.to_string(), format!("{ended}. {}", gate.line)),
        feature => {
            let locked = status.lapsed.as_ref().map_or(0, |l| l.locked_profiles);
            let paused = match feature {
                Feature::Connections => "Connections are paused.".to_owned(),
                Feature::Machines => "Machines are stopped, still joined.".to_owned(),
                _ if locked == 1 => "1 profile is locked and signed out.".to_owned(),
                _ if locked > 1 => format!("{locked} profiles are locked and signed out."),
                _ => "Other profiles are locked and signed out.".to_owned(),
            };
            (
                ended,
                format!("{paused} Your main profile stays fully usable, and nothing was deleted."),
            )
        }
    };
    let other = match actions.instead.clone() {
        Some((label, instead)) => {
            ui::text_action("pro-card-instead", label).on_click(move |_, w, cx| instead(w, cx))
        }
        None => quiet("pro-card-details", "Plan details")
            .on_click(|_, _, cx| crate::desktop::settings_window::show_pro(cx)),
    };
    frame(Tone::Neutral)
        .child(head("lock", c.muted, title))
        .child(line(body))
        .child(
            row()
                .children(
                    renew_label(status)
                        .map(|label| primary("pro-card-start", label).on_click(start(gate))),
                )
                .child(other),
        )
}
