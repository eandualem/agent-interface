//! Settings › Pro: the plan Agent Interface Core reports, drawn from the app's one
//! [`pro::Session`](super::pro::Session). Signing in here is the same
//! sign-in every Pro card starts, so it goes on after Settings closes.
use super::{
    components as ui,
    design::{Colors, colors, tokens},
    name::NameField,
    pro::{self, Gate, Load, Phase, Session, Step, copy},
    reads::{luminance, step_that_reads},
};
use agent_interface_roster::pro::{Feature, Plan, Status};
use gpui::{Context, Div, Entity, Rgba, SharedString, Subscription, Window, div, prelude::*, px};

pub(super) struct Pro {
    session: Entity<Session>,
    code: Entity<NameField>,
    /// Forget was chosen once and waits for the second, confirming click.
    forgetting: bool,
    _session: Subscription,
}

impl Pro {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = pro::session(cx);
        let observed = cx.observe(&session, |_, _, cx| cx.notify());
        Self {
            code: pro::code_field(window, cx),
            session,
            forgetting: false,
            _session: observed,
        }
    }

    /// Reads the plan again, as coming back to the page does.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.forgetting = false;
        self.session.update(cx, |s, cx| s.refresh(cx));
    }

    /// The first click asks; the second forgets the account on this machine.
    fn forget(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        if session.busy || session.signing_in() {
            return;
        }
        if !self.forgetting {
            self.forgetting = true;
            cx.notify();
            return;
        }
        self.forgetting = false;
        self.session.update(cx, |s, cx| s.forget(cx));
    }

    fn keep(&mut self, cx: &mut Context<Self>) {
        self.forgetting = false;
        cx.notify();
    }
}

/// The Try Pro card's words, which the waiting card keeps.
fn gate() -> Gate {
    let mut gate = Gate::new("settings-pro", Feature::Other);
    gate.title = "Try Pro".into();
    gate.line = copy::TRY_PRO.into();
    gate.held = Some("This page updates by itself when you are signed in.".into());
    gate.kept = Some("Your plan is unchanged.".into());
    gate
}

/// A small rounded label beside the plan's name.
fn pill(label: impl Into<SharedString>, fill: Option<Rgba>, color: Rgba) -> Div {
    let (t, c) = (tokens(), colors());
    let pill = ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.chip))
            .px(px(t.space.s8))
            .rounded(px(t.radius.pill))
            .text_color(color),
        &t.text.meta,
    );
    match fill {
        Some(fill) => pill.bg(fill),
        None => pill.border(px(t.size.hairline)).border_color(c.line_strong),
    }
    .child(label.into())
}

/// The fill and the words of a pill in `ok`. On its own tint `ok` is too weak
/// in some themes, so the words go toward black on a light page, toward white
/// on a dark one, until they read: they keep their hue.
pub(super) fn ok_pill(c: &Colors) -> (Rgba, Rgba) {
    let fill = Rgba { a: 0.14, ..c.ok };
    // The pill stands on the plan's card.
    let ground = ui::over(fill, c.panel);
    let end = if luminance(c.panel) > luminance(c.text) {
        gpui::rgb(0x000000)
    } else {
        gpui::rgb(0xffffff)
    };
    (fill, step_that_reads(c.ok, end, &[(ground, 4.5)]))
}

/// The plan's name and the pill that says where it stands.
fn heading(status: &Status, phase: Phase) -> (&'static str, Option<Div>) {
    let c = colors();
    let amber = |label: String| Some(pill(label, Some(c.accent_soft), c.accent_text));
    let ok = |label: &'static str| {
        let (fill, words) = ok_pill(c);
        Some(pill(label, Some(fill), words))
    };
    match (phase, status.plan) {
        (Phase::Free | Phase::Closed, _) => ("Free", Some(pill("Your plan", None, c.muted))),
        (Phase::Ended, _) => {
            let label = status.expires_at.as_deref().map_or_else(
                || "Pro ended".to_owned(),
                |at| format!("Pro ended {}", copy::day(at)),
            );
            ("Free", Some(pill(label, None, c.muted)))
        }
        (_, Plan::Owner) => ("Owner", ok("Does not expire")),
        (Phase::Ending, plan) => {
            let name = if plan == Plan::ProTrial {
                "Pro Trial"
            } else {
                "Pro"
            };
            let left = status
                .days_left
                .map_or_else(|| "Ends soon".to_owned(), copy::left);
            (name, amber(left))
        }
        (_, Plan::ProTrial) if status.founding_member == Some(true) => {
            let label = status.expires_at.as_deref().map_or_else(
                || "Founding Member".to_owned(),
                |at| format!("Founding Member, free until {}", copy::day(at)),
            );
            ("Pro Trial", amber(label))
        }
        (_, Plan::ProTrial) => ("Pro Trial", None),
        (_, Plan::Pro) => ("Pro", ok("Active")),
        _ => ("Unknown plan", None),
    }
}

/// One line of the plan card: what it covers, its value, and on Free what
/// Pro gives.
fn limit(icon: &str, label: &'static str, value: Div, with_pro: Option<&'static str>) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .min_h(px(t.size.group_row))
            .px(px(t.space.s14))
            .border_t(px(t.size.hairline))
            .border_color(c.line),
        &t.text.row,
    )
    .child(ui::icon(icon, t.size.icon, c.muted))
    .child(div().flex_1().min_w_0().text_color(c.text_2).child(label))
    .child(value.text_color(c.text))
    .children(with_pro.map(|more| {
        div()
            .w(px(t.size.settings_nav * 0.6))
            .flex()
            .justify_end()
            .text_color(c.accent_text)
            .child(more)
    }))
}

/// A limit's value, with what lapsed beside it once Pro ended.
fn value(text: String, lapsed: Option<String>) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .items_baseline()
        .gap(px(t.space.s4))
        .child(text)
        .children(lapsed.map(|lapsed| {
            ui::text(div().text_color(c.muted), &t.text.meta).child(format!("· {lapsed}"))
        }))
}

/// The plan card's three limits, as Agent Interface Core reports them.
fn limits(status: &Status, free: bool) -> [Div; 3] {
    let count = |n: Option<u32>| n.map_or("No limit".to_owned(), |n| n.to_string());
    let lapsed = |n: u32, what: &str| (n > 0).then(|| format!("{n} {what}"));
    let (locked, stopped, paused) = status.lapsed.as_ref().map_or((None, None, None), |l| {
        (
            lapsed(l.locked_profiles, "locked"),
            lapsed(l.stopped_machines, "stopped"),
            lapsed(l.paused_connections, "paused"),
        )
    });
    let on = if status.limits.connections {
        "On"
    } else {
        "Off"
    };
    [
        limit(
            "layers",
            "Profiles on this machine",
            value(count(status.limits.profiles), locked),
            free.then_some("More"),
        ),
        limit(
            "server",
            "Machines in a profile",
            value(count(status.limits.machines), stopped),
            free.then_some("More"),
        ),
        limit(
            "users",
            "Connections and sharing",
            value(on.to_owned(), paused),
            free.then_some("On"),
        ),
    ]
}

/// The plan's dates, as Agent Interface Core counts them.
fn ends(status: &Status) -> Option<String> {
    let on = status.expires_at.as_deref().map(copy::day)?;
    let left = status.days_left.map(copy::days_left).unwrap_or_default();
    Some(format!("Ends on {on}. {left}").trim_end().to_owned())
}

fn section() -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s10))
            .px(px(t.space.s14))
            .py(px(t.space.s10))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.text_2),
        &t.text.body,
    )
}

fn actions() -> Div {
    let t = tokens();
    div().flex().flex_wrap().items_center().gap(px(t.space.s8))
}

fn meta(text: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(div().text_color(c.muted), &t.text.meta).child(text.into())
}

/// A card that says only where reading the plan stands.
fn notice(icon: Option<(&str, Rgba)>, line: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    ui::group_card().child(
        section().border_t_0().child(
            div()
                .flex()
                .items_start()
                .gap(px(t.space.s8))
                .text_color(c.text)
                .children(icon.map(|(name, color)| {
                    div().pt(px(2.0)).child(ui::icon(name, t.size.icon, color))
                }))
                .child(div().flex_1().min_w_0().child(line.into())),
        ),
    )
}

fn check_again(cx: &mut Context<Pro>) -> impl IntoElement + use<> {
    check_again_as("pro-check-again", cx)
}

/// Another Check again on a page that can have both, under an ID of its own.
fn check_again_as(id: &'static str, cx: &mut Context<Pro>) -> impl IntoElement + use<> {
    ui::button(id, "Check again", ui::Button::Quiet)
        .on_click(cx.listener(|page, _, _, cx| page.refresh(cx)))
}

/// Starts the one browser sign-in.
fn start(_: &mut Context<Pro>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + use<> {
    |_, _, cx| pro::session(cx).update(cx, |s, cx| s.start(cx))
}

impl Pro {
    /// The plan card: its name, its limits, and where it stands.
    fn plan(&self, status: &Status, phase: Phase, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let free = matches!(phase, Phase::Free | Phase::Closed);
        let (name, badge) = heading(status, phase);
        let head = div()
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .px(px(t.space.s14))
            .py(px(t.space.s10))
            .child(ui::text(div().text_color(c.text), &t.text.card_title).child(name))
            .children(badge)
            .child(div().flex_1())
            .children(free.then(|| {
                meta("With Pro")
                    .w(px(t.size.settings_nav * 0.6))
                    .flex()
                    .justify_end()
            }));
        let card = ui::group_card().child(head).children(limits(status, free));
        if free {
            return card.child(section().child(meta(
                "One profile on one machine, with every feature except Connections.",
            )));
        }
        let mut words = section();
        match phase {
            Phase::Ended => words = words.child(copy::ENDED),
            _ if status.plan == Plan::Owner => {
                return card.child(section().child("An owner licence. It does not expire."));
            }
            _ => {
                let founding =
                    status.plan == Plan::ProTrial && status.founding_member == Some(true);
                // A Founding Member's pill says until when it is free, but in
                // the last days it counts them.
                words = words.children(match (founding, phase) {
                    (true, Phase::On) => status.days_left.map(copy::days_left),
                    (true, _) => {
                        ends(status).map(|ends| format!("Your first month is free. {ends}"))
                    }
                    _ => ends(status),
                });
                if status.plan == Plan::ProTrial || phase == Phase::Ending {
                    words = words.child(meta(copy::WHEN_ENDS));
                }
            }
        }
        card.child(words.child(self.account(status, phase, cx)))
    }

    /// Renew or keep Pro, and forget the account: two steps, in place.
    fn account(&self, status: &Status, phase: Phase, cx: &mut Context<Self>) -> Div {
        let c = colors();
        let busy = self.session.read(cx).busy || self.session.read(cx).signing_in();
        if self.forgetting && !busy {
            return div()
                .flex()
                .flex_col()
                .gap(px(tokens().space.s10))
                .child(
                    div()
                        .text_color(c.text)
                        .child("Forget this account on this machine?"),
                )
                .child(meta(
                    "This machine goes back to Free. Your Pro stays with your account, and you \
                     can sign in again at any time. Nothing is deleted.",
                ))
                .child(
                    actions()
                        .child(
                            ui::button("pro-forget", "Forget account", ui::Button::Danger)
                                .on_click(cx.listener(|page, _, _, cx| page.forget(cx))),
                        )
                        .child(
                            ui::button("pro-forget-keep", "Keep it", ui::Button::Quiet)
                                .on_click(cx.listener(|page, _, _, cx| page.keep(cx))),
                        ),
                );
        }
        let mut row = actions();
        if let Some(label) = pro::renew_label(status) {
            let kind = match phase {
                Phase::Ended | Phase::Ending => ui::Button::Primary,
                _ => ui::Button::Quiet,
            };
            row = row.child(if busy {
                ui::busy_button("pro-renew", label)
            } else {
                ui::button("pro-renew", label, kind).on_click(start(cx))
            });
        }
        // Not while a sign-in is under way: it would sign this machine back in.
        row.when(!busy, |row| {
            row.child(
                ui::text_action("pro-forget", "Forget this account")
                    .on_click(cx.listener(|page, _, _, cx| page.forget(cx))),
            )
        })
    }

    /// Below a Free plan: the invitation, the sign-in under way, or why it
    /// did not finish. A sign-in started elsewhere shows here too.
    fn offer(
        &self,
        status: &Status,
        phase: Phase,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let gate = gate();
        let session = self.session.read(cx);
        match &session.step {
            Step::Starting | Step::Waiting(_) => {
                let mine = session.pending.is_none();
                return Some(pro::sign_in(session, &gate, mine, &self.code, window, cx));
            }
            // A failed resume of another surface's action is that surface's to show.
            Step::Failed(reason) if session.pending.is_none() => {
                return Some(pro::failed(reason.clone(), gate.kept));
            }
            _ => {}
        }
        let (t, c) = (tokens(), colors());
        if phase == Phase::Closed {
            return Some(
                pro::frame(pro::Tone::Neutral)
                    .child(pro::head("sparkles", c.muted, "Pro sign-up isn't open yet"))
                    .child(pro::line(
                        "Your Free plan works as it does now. If you already have Pro, you can \
                         sign in.",
                    ))
                    .child(
                        actions()
                            .child(check_again(cx))
                            .child(ui::text_action("pro-sign-in", "Sign in").on_click(start(cx))),
                    ),
            );
        }
        if phase != Phase::Free {
            return None;
        }
        Some(
            pro::frame(pro::Tone::Pro)
                .p(px(t.space.s16))
                .child(pro::head("sparkles", c.accent, gate.title))
                .child(pro::line(gate.line))
                .children(pro::offer(status))
                .child(
                    actions()
                        .child(
                            ui::button(
                                "pro-start",
                                pro::start_label(Some(status)),
                                ui::Button::Primary,
                            )
                            .on_click(start(cx)),
                        )
                        .child(ui::text_action("pro-sign-in", "Sign in").on_click(start(cx))),
                )
                .child(pro::keep(copy::WHEN_ENDS_FREE)),
        )
    }
}

impl Render for Pro {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let body = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s12))
            // Settings' header names the page.
            .child(ui::text(div().text_color(c.muted), &t.text.status).child(
                "Agent Interface Core checks the plan; nothing about it is kept in Agent Interface.",
            ));
        let session = self.session.read(cx);
        let (stale, note) = (session.stale.clone(), session.note.clone());
        let load = match &session.load {
            Load::Loading => Load::Loading,
            Load::Absent => Load::Absent,
            Load::Failed {
                reason,
                unreachable,
            } => Load::Failed {
                reason: reason.clone(),
                unreachable: *unreachable,
            },
            Load::Ready(status) => Load::Ready(status.clone()),
        };
        let status = match load {
            Load::Loading => {
                return body.child(
                    notice(None, "Reading the plan…").child(
                        div()
                            .absolute()
                            .right(px(t.space.s14))
                            .top(px(t.space.s10))
                            .child(ui::spinner("pro-reading", c.muted)),
                    ),
                );
            }
            Load::Absent => {
                return body.child(
                    notice(
                        Some(("info", c.muted)),
                        "Pro lives in Agent Interface Core, which isn't installed on this machine.",
                    )
                    .child(
                        section()
                            .border_t_0()
                            .pt_0()
                            .child(meta("Terminals, tabs and layouts work without it."))
                            .child(actions().child(check_again(cx))),
                    ),
                );
            }
            Load::Failed { reason, .. } => {
                return body.child(
                    notice(Some(("alert-triangle", c.attention)), reason).child(
                        section()
                            .border_t_0()
                            .pt_0()
                            .child(actions().child(check_again(cx))),
                    ),
                );
            }
            Load::Ready(status) => status,
        };
        let phase = pro::phase(&status);
        let mut body = body.child(self.plan(&status, phase, cx));
        if let Some(stale) = stale {
            body = body
                .child(ui::group_note(stale))
                .child(div().child(check_again_as("pro-check-stale", cx)));
        }
        // Every card under the plan spans the page, as the plan card does.
        body.children(
            self.offer(&status, phase, window, cx)
                .map(|card| card.max_w_full()),
        )
        .children(note.map(ui::group_note))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::{allow_external_wakes, write_test_script};
    use crate::profiles::Client;
    use gpui::{TestAppContext, VisualTestContext};

    const FREE: &str = r#"{"plan":"free","state":"active","limits":{"profiles":1,"machines":1,"connections":false},"signup":"open"}"#;
    const TRIAL: &str = r#"{"plan":"pro_trial","state":"active","days_left":30,"email":"alice@example.com","account_id":"acct-1","limits":{"profiles":null,"machines":null,"connections":true},"signup":"open"}"#;

    #[gpui::test]
    fn forget_asks_once_then_forgets_and_reads_free(cx: &mut TestAppContext) {
        allow_external_wakes(cx);
        let dir = tempfile::tempdir().unwrap();
        let (log, gone) = (dir.path().join("calls.log"), dir.path().join("gone"));
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\ncase \"$2\" in\n  status) if [ -f '{gone}' ]; \
             then printf '%s\\n' '{FREE}'; else printf '%s\\n' '{TRIAL}'; fi ;;\n  forget) \
             touch '{gone}'; printf '{{}}\\n' ;;\n  *) exit 1 ;;\nesac\n",
            log = log.display(),
            gone = gone.display(),
        );
        let path = write_test_script(dir.path(), "core", &script);
        let client = Client::for_test(
            path,
            dir.path().to_path_buf(),
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        );
        cx.update(|cx| pro::use_session(client, cx));
        let (view, vcx): (_, &mut VisualTestContext) = cx.add_window_view(Pro::new);
        vcx.run_until_parked();

        view.update_in(vcx, |page, _, cx| page.forget(cx));
        vcx.run_until_parked();
        view.read_with(vcx, |page, _| assert!(page.forgetting));
        assert!(!std::fs::read_to_string(&log).unwrap().contains("forget"));

        view.update_in(vcx, |page, _, cx| page.forget(cx));
        vcx.run_until_parked();
        view.read_with(vcx, |page, cx| {
            assert!(!page.forgetting);
            let session = page.session.read(cx);
            assert!(matches!(&session.load, Load::Ready(s) if s.plan == Plan::Free));
            assert!(
                session
                    .note
                    .as_deref()
                    .is_some_and(|n| n.contains("forgotten"))
            );
        });
        assert!(
            std::fs::read_to_string(&log)
                .unwrap()
                .lines()
                .any(|line| line == "pro forget --json")
        );
    }
}
