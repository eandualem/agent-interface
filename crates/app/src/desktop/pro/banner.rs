//! The strip at the top of workspace windows around the end of Pro: in its
//! last days, with Keep Pro while it is sold, then waiting in place for the
//! browser sign-in; once, when Pro has just ended; and for a few seconds when
//! Pro goes on or is back. Closing it lasts until the day count or the phase
//! moves.
use super::{Flash, Phase, Session, Step, card::with_session, copy, phase, renew_label, session};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    name::NameField,
};
use agent_interface_roster::pro::Status;
use gpui::{Context, Div, Entity, SharedString, Window, div, prelude::*, px};

/// Below this width the sentence keeps its two essentials, and the quiet
/// link goes where a button stands: the whole sentence is on Settings › Pro.
const COMPACT: f32 = 760.0;

/// What the strip is about.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// Pro's last days: Keep Pro, while it is sold.
    Ending,
    /// Pro has just ended: Renew Pro, or Sign in.
    Ended,
    /// Pro went on or is back, for a few seconds.
    Flash,
}

/// The strip's sentence, and what it is about.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Shown {
    pub kind: Kind,
    pub sentence: String,
}

/// What the strip shows at `now`, if anything; `compact` for a window under
/// [`COMPACT`] wide.
pub(super) fn shown(
    session: &Session,
    compact: bool,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<Shown> {
    if let Some(flash) = &session.flash {
        return Some(Shown {
            kind: Kind::Flash,
            sentence: flashed(flash),
        });
    }
    let status = session.status()?;
    let phase = phase(status);
    if session.dismissed == Some((phase, status.days_left)) {
        return None;
    }
    let ends = status
        .expires_at
        .as_deref()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok());
    match phase {
        // A plan read before the end may still say it is coming.
        Phase::Ending if !ends.is_some_and(|at| at <= now) => Some(Shown {
            kind: Kind::Ending,
            sentence: ending(status, compact),
        }),
        Phase::Ended => {
            let today = ends.is_some_and(|at| {
                at.with_timezone(&chrono::Local).date_naive()
                    == now.with_timezone(&chrono::Local).date_naive()
            });
            (session.ended_here || today).then(|| Shown {
                kind: Kind::Ended,
                sentence: ended(status, today, compact),
            })
        }
        _ => None,
    }
}

fn ending(status: &Status, compact: bool) -> String {
    let when = match status.days_left {
        Some(0) => "today".to_owned(),
        Some(1) => "in 1 day".to_owned(),
        Some(days) => format!("in {days} days"),
        None => "soon".to_owned(),
    };
    if compact {
        format!("Pro ends {when}. Your main profile stays. Nothing is deleted.")
    } else {
        format!("Pro ends {when}. {}", copy::WHEN_ENDS)
    }
}

fn ended(status: &Status, today: bool, compact: bool) -> String {
    let when = match status.expires_at.as_deref() {
        _ if today => "Pro ended today.".to_owned(),
        Some(at) => format!("Pro ended on {}.", copy::day(at)),
        None => "Pro ended.".to_owned(),
    };
    if compact {
        return format!("{when} Your main profile is fully usable. Nothing was deleted.");
    }
    let stopped = "machines and Connections are stopped.";
    let locked = match status.lapsed.as_ref().map(|l| l.locked_profiles) {
        Some(0) => "Machines and Connections are stopped.".to_owned(),
        Some(1) => format!("1 profile is locked and signed out, and {stopped}"),
        Some(n) => format!("{n} profiles are locked and signed out, and {stopped}"),
        None => format!("Other profiles are locked and signed out, and {stopped}"),
    };
    format!("{when} Your main profile is fully usable. {locked} Nothing was deleted.")
}

fn flashed(flash: &Flash) -> String {
    match flash {
        Flash::Kept(Some(at)) => format!("Pro continues. Ends on {}.", copy::day(at)),
        Flash::Kept(None) => "Pro continues.".to_owned(),
        Flash::Back(locked) => {
            let unlocked = match locked {
                Some(0) => String::new(),
                Some(1) => " 1 profile is unlocked.".to_owned(),
                Some(n) => format!(" {n} profiles are unlocked."),
                None => " Your profiles are unlocked.".to_owned(),
            };
            format!("Pro is back.{unlocked} Machines and Connections are running again.")
        }
    }
}

/// Whether the strip shows the field for a one-time code.
pub fn asks_for_code(cx: &gpui::App) -> bool {
    super::read(cx).is_some_and(|session| {
        shown(session, false, chrono::Utc::now()).is_some_and(|shown| shown.kind != Kind::Flash)
            && matches!(&session.step, Step::Waiting(login) if login.pasting)
    })
}

/// The strip, as the session stands, for a window; `code` keeps the field a
/// one-time code is pasted in, made once the sign-in waits.
pub fn band<V: 'static>(
    code: &mut Option<Entity<NameField>>,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Option<Div> {
    // A workspace window is never narrower than 640, so the buttons always
    // fit beside the sentence.
    let compact = f32::from(window.viewport_size().width) < COMPACT;
    let waiting = {
        let session = super::read(cx)?;
        shown(session, compact, chrono::Utc::now())?;
        matches!(session.step, Step::Waiting(_))
    };
    if waiting && code.is_none() {
        *code = Some(super::code_field(window, cx));
    }
    let session = super::read(cx)?;
    let shown = shown(session, compact, chrono::Utc::now())?;
    let (t, c) = (tokens(), colors());
    let neutral = shown.kind == Kind::Ended;
    let (icon, tint) = match shown.kind {
        Kind::Ending => ("sparkles", c.accent_text),
        Kind::Ended => ("lock", c.muted),
        Kind::Flash => ("check", c.ok),
    };
    let mut text: Div = div().flex_1().min_w_0().child(shown.sentence.clone());
    let mut buttons = div().flex().flex_wrap().items_center().gap(px(t.space.s8));
    let status = session.status();
    if shown.kind != Kind::Flash {
        match &session.step {
            Step::Starting => {
                buttons = buttons.child(ui::busy_button("pro-banner-start", "Opening browser…"));
            }
            Step::Waiting(login) => {
                let code = code.clone()?;
                if login.pasting {
                    let focused = code.read(cx).focus.is_focused(window);
                    text = paste(&code, focused, login.verifying, login.refused.clone());
                    buttons = buttons.children((!login.verifying).then(|| {
                        ui::text_action("pro-banner-back", "Back to waiting")
                            .on_click(with_session(|s, cx| s.paste(false, cx)))
                    }));
                } else {
                    text = div()
                        .flex_1()
                        .min_w_0()
                        .child("Finish signing in in your browser…");
                    let url = login.url.clone();
                    buttons = buttons
                        .child(
                            ui::button(
                                "pro-banner-open",
                                "Open browser again",
                                ui::Button::Secondary,
                            )
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                        )
                        .child(
                            ui::text_action("pro-banner-paste", "Paste a one-time code").on_click(
                                move |_, window, cx| {
                                    super::session(cx).update(cx, |s, cx| s.paste(true, cx));
                                    window.focus(&code.read(cx).focus.clone(), cx);
                                },
                            ),
                        );
                }
                // While the code is checked, Cancel would do nothing.
                buttons = buttons.children((!login.verifying).then(|| {
                    ui::text_action("pro-banner-cancel", "Cancel")
                        .on_click(with_session(Session::cancel))
                }));
            }
            // A sign-in started here, holding nothing, failed.
            Step::Failed(reason) if session.pending.is_none() => {
                text = div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c.attention_text)
                    .child(reason.clone());
                buttons = buttons
                    .child(
                        ui::button("pro-banner-retry", "Try again", ui::Button::Secondary)
                            .on_click(with_session(|s, cx| {
                                s.cancel(cx);
                                s.start(cx);
                            })),
                    )
                    .child(
                        ui::text_action("pro-banner-cancel", "Cancel")
                            .on_click(with_session(Session::cancel)),
                    );
            }
            _ => {
                let label = status.and_then(renew_label);
                buttons = buttons.children(label.map(|label| {
                    ui::button("pro-banner-start", label, ui::Button::Secondary)
                        .on_click(with_session(Session::start))
                }));
                if !compact || label.is_none() {
                    buttons = buttons.child(match shown.kind {
                        Kind::Ended => ui::text_action("pro-banner-locked", "See what's locked")
                            .on_click(|_, _, cx| {
                                crate::desktop::settings_window::show_profiles(cx)
                            }),
                        _ => ui::text_action("pro-banner-open", "Plan details")
                            .on_click(|_, _, cx| crate::desktop::settings_window::show_pro(cx)),
                    });
                }
            }
        }
    }
    Some(
        ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .pl(px(t.space.s12))
                .pr(px(t.space.s6))
                .py(px(t.space.s6))
                .gap(px(t.space.s8))
                .bg(if neutral { c.panel } else { c.accent_soft })
                .border_b(px(t.size.hairline))
                .border_color(c.line)
                .text_color(c.text),
            &t.text.status,
        )
        .child(ui::icon(icon, t.size.icon - 1.0, tint))
        .child(text)
        .child(buttons)
        .child(ui::icon_button("pro-banner-dismiss", "x").on_click(with_session(Session::dismiss))),
    )
}

/// The field and Verify, in the sentence's place.
fn paste(
    code: &Entity<NameField>,
    focused: bool,
    verifying: bool,
    refused: Option<SharedString>,
) -> Div {
    let (t, c) = (tokens(), colors());
    let field = code.clone();
    let verify = if verifying {
        ui::busy_button("pro-banner-verify", "Verifying…")
    } else {
        ui::button("pro-banner-verify", "Verify", ui::Button::Primary).on_click(move |_, _, cx| {
            let field = field.clone();
            session(cx).update(cx, |s, cx| s.complete(&field, cx));
        })
    };
    div()
        .flex()
        .flex_wrap()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(t.space.s8))
        .child(
            ui::setup_field(focused)
                .debug_selector(|| "pro-banner-code".into())
                .w(px(t.size.setup_column / 2.0))
                .max_w_full()
                .child(code.clone()),
        )
        .child(verify)
        .children(refused.map(|why| div().text_color(c.attention_text).child(why)))
}
