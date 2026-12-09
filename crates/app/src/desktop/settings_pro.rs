//! Settings › Pro: the plan Agent Backbone reports, and sign-up with an email
//! and the 6-digit code sent to it. Agent Backbone holds the licence and
//! enforces every limit; this page only shows them and asks it to sign up.
use super::{
    components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField},
    settings::Settings,
};
use crate::profiles::{Client, Error, ProFailure};
use agent_interface_roster::pro::{Code, Feature, Plan, Refusal, Standing, Status};
use gpui::{Context, Entity, SharedString, Subscription, Window, div, prelude::*, px};
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether a `pro` request is under way, wherever it was started.
static RUNNING: AtomicBool = AtomicBool::new(false);

enum Load {
    Loading,
    /// Agent Backbone is not installed: no `backbone` command was found.
    Absent,
    Failed(SharedString),
    Ready(Status),
}

#[derive(Clone, PartialEq)]
enum Step {
    Idle,
    Email,
    Code(String),
}

pub(super) struct Pro {
    client: Option<Client>,
    load: Load,
    step: Step,
    email: Entity<NameField>,
    code: Entity<NameField>,
    busy: bool,
    /// What the last action did, or why it was refused.
    note: Option<SharedString>,
    /// Forget was chosen once and waits for the second, confirming click.
    forgetting: bool,
    /// Each status read's number; only the latest one is shown.
    reads: u64,
    /// Why the plan shown could not be read again, so it may be out of date.
    stale: Option<SharedString>,
    /// A code was sent: the code field takes the keyboard when it is drawn.
    focus_code: bool,
    _events: Vec<Subscription>,
}

impl Pro {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(None, window, cx)
    }

    #[cfg(test)]
    fn for_test(client: Client, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(Some(client), window, cx)
    }

    fn build(client: Option<Client>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let email = cx.new(|cx| NameField::bare("", window, cx));
        let code = cx.new(|cx| NameField::bare("", window, cx));
        let events = vec![
            cx.subscribe_in(&email, window, |page, _, event, window, cx| match event {
                NameEvent::Save => page.send(window, cx),
                NameEvent::Cancel => page.cancel(cx),
                NameEvent::Changed(_) => {}
            }),
            cx.subscribe_in(&code, window, |page, _, event, _, cx| match event {
                NameEvent::Save => page.verify(cx),
                NameEvent::Cancel => page.cancel(cx),
                NameEvent::Changed(_) => {}
            }),
        ];
        let mut page = Self {
            client,
            load: Load::Loading,
            step: Step::Idle,
            email,
            code,
            busy: false,
            note: None,
            forgetting: false,
            reads: 0,
            stale: None,
            focus_code: false,
            _events: events,
        };
        page.refresh(cx);
        page
    }

    /// Reads the plan again. A read started earlier is then ignored, and a
    /// failed read keeps the plan already shown.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.forgetting = false;
        self.reads += 1;
        let read = self.reads;
        let client = self.client.clone();
        let work = cx.background_executor().spawn(async move {
            let client = client.or_else(super::onboarding::probe::profile_client)?;
            let status = client.pro_status(&|| true);
            Some((client, status))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |page, cx| {
                if page.reads != read {
                    return;
                }
                page.load = match result {
                    None => Load::Absent,
                    Some((client, status)) => {
                        page.client = Some(client);
                        match status {
                            Ok(status) => {
                                super::pro_banner::show(&status, cx);
                                page.stale = None;
                                Load::Ready(status)
                            }
                            Err(failure) if matches!(page.load, Load::Ready(_)) => {
                                page.stale = Some(unread(&failure));
                                cx.notify();
                                return;
                            }
                            Err(failure) => Load::Failed(unread(&failure)),
                        }
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.step = Step::Email;
        self.note = None;
        self.code.update(cx, |field, cx| field.clear(cx));
        window.focus(&self.email.read(cx).focus.clone(), cx);
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.forgetting = false;
        self.step = Step::Idle;
        self.note = None;
        self.code.update(cx, |field, cx| field.clear(cx));
        cx.notify();
    }

    /// Asks Agent Backbone to send a code to the typed email.
    fn send(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.email.read(cx).composing() {
            return;
        }
        let email = self.email.read(cx).value().trim().to_owned();
        if !plausible_email(&email) {
            self.note = Some("Type the email address to send the code to.".into());
            cx.notify();
            return;
        }
        let Some((version, accepted_at)) = Settings::current().terms else {
            self.note = Some("Accept the terms first: restart Agent Interface.".into());
            cx.notify();
            return;
        };
        self.run(
            vec![
                "signup".into(),
                email.clone(),
                "--terms-version".into(),
                version,
                "--terms-accepted-at".into(),
                accepted_at,
            ],
            cx,
            move |page, _, _| {
                page.step = Step::Code(email.clone());
                page.focus_code = true;
                page.note = Some(
                    format!("A 6-digit code is on its way to {email}. It works for 10 minutes.")
                        .into(),
                );
            },
        );
    }

    /// Asks Agent Backbone to check the typed code.
    fn verify(&mut self, cx: &mut Context<Self>) {
        let Step::Code(email) = self.step.clone() else {
            return;
        };
        if self.busy || self.code.read(cx).composing() {
            return;
        }
        let code: String = self
            .code
            .read(cx)
            .value()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            self.note = Some("Type the 6-digit code from the email.".into());
            cx.notify();
            return;
        }
        self.run(vec!["verify".into(), email, code], cx, |page, body, _| {
            page.step = Step::Idle;
            page.note = None;
            if let Some(status) = Status::parse(body) {
                page.load = Load::Ready(status);
            }
        });
    }

    fn forget(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if !self.forgetting {
            self.forgetting = true;
            cx.notify();
            return;
        }
        self.forgetting = false;
        self.run(vec!["forget".into()], cx, |page, _, _| {
            page.note = Some("The account was deleted, and Pro removed from this machine.".into());
            // Its plan is gone: show none until the next read says what is.
            page.load = Load::Loading;
        });
    }

    /// Runs `backbone pro ARGUMENTS`, then `done` with its body, or shows
    /// why it was refused. The status is read again afterwards either way.
    fn run(
        &mut self,
        arguments: Vec<String>,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, &[u8], &mut Context<Self>) + 'static,
    ) {
        let Some(client) = self.client.clone().filter(|_| !self.busy) else {
            return;
        };
        // One request at a time, also across a closed and reopened Settings.
        if RUNNING.swap(true, Ordering::SeqCst) {
            self.note =
                Some("An earlier request is still under way. Try again in a moment.".into());
            cx.notify();
            return;
        }
        self.busy = true;
        self.note = None;
        let forgets = arguments.first().map(String::as_str) == Some("forget");
        let work = cx.background_executor().spawn(async move {
            let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
            let result = client.pro(&arguments, &|| true);
            RUNNING.store(false, Ordering::SeqCst);
            result
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            // The account is gone even if Settings closed meanwhile.
            if forgets && result.is_ok() {
                cx.update(super::pro_banner::forget);
            }
            let _ = this.update(cx, |page, cx| {
                page.busy = false;
                match result {
                    Ok(body) => done(page, &body, cx),
                    Err(ProFailure::Refused(refusal)) => page.note = Some(refused(&refusal).into()),
                    Err(failure) => page.note = Some(unavailable(&failure)),
                }
                page.refresh(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// A first check before Agent Backbone and the website check it properly.
fn plausible_email(email: &str) -> bool {
    let mut parts = email.splitn(2, '@');
    let (local, domain) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    !local.is_empty()
        && !local.starts_with('-')
        && domain.contains('.')
        && email.len() <= 254
        && !email.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Why the plan could not be read.
fn unread(failure: &ProFailure) -> SharedString {
    match failure {
        ProFailure::Unreachable => {
            "Agent Backbone's service isn't running. Start it, then check again.".into()
        }
        ProFailure::Failed(Error::CommandFailed | Error::Profile(_)) => {
            "This Agent Backbone has no Pro yet. Update it to sign up.".into()
        }
        _ => "Agent Backbone didn't answer. Check again in a moment.".into(),
    }
}

/// Why a `pro` command did not succeed, when Agent Backbone did not refuse it.
fn unavailable(failure: &ProFailure) -> SharedString {
    match failure {
        ProFailure::Refused(refusal) => refused(refusal).into(),
        ProFailure::Unreachable => {
            "Agent Backbone's service isn't running. Start it, then try again.".into()
        }
        ProFailure::Unknown => "Agent Backbone didn't say whether that worked. Check the plan \
            above before trying again."
            .into(),
        // The plan was read, so this Agent Backbone has Pro: the request failed.
        ProFailure::Failed(Error::CommandFailed | Error::Profile(_)) => {
            "Agent Backbone couldn't do that. Try again.".into()
        }
        // A request that ran out of time may still have been carried out.
        ProFailure::Failed(Error::TimedOut) => unavailable(&ProFailure::Unknown),
        ProFailure::Failed(_) => "Agent Backbone couldn't be asked. Try again.".into(),
    }
}

/// The sentence a refusal from a `pro` command is shown with.
fn refused(refusal: &Refusal) -> String {
    match &refusal.code {
        Code::InvalidEmail => "That email address wasn't accepted. Check it and try again.".into(),
        Code::InvalidCode => match refusal.tries_left {
            Some(0) => "That code isn't right, and no tries are left. Ask for a new code.".into(),
            Some(1) => "That code isn't right. 1 try left.".into(),
            Some(tries) => format!("That code isn't right. {tries} tries left."),
            None => "That code isn't right.".into(),
        },
        Code::CodeExpired => "That code has expired. Ask for a new one.".into(),
        Code::TooManyAttempts => match refusal.retry_after {
            Some(seconds) => {
                let minutes = seconds.div_ceil(60).max(1);
                let unit = if minutes == 1 { "minute" } else { "minutes" };
                format!("Too many tries. Try again in {minutes} {unit}.")
            }
            None => "Too many tries. Try again later.".into(),
        },
        Code::SignupClosed => "Pro sign-up isn't open yet.".into(),
        Code::SignupUnavailable => {
            "Agent Backbone couldn't reach the sign-up service. Check the connection and try again."
                .into()
        }
        Code::TermsOutdated => {
            "Sign-up needs newer terms than this Agent Interface shows. Update Agent Interface, then sign up."
                .into()
        }
        Code::ProRequired => refusal.feature.unwrap_or(Feature::Other).needs_pro().into(),
        Code::Other(code) => refusal
            .message
            .clone()
            .unwrap_or_else(|| format!("Agent Backbone refused this ({code}).")),
    }
}

/// The plan's name.
fn plan_name(plan: Plan) -> &'static str {
    match plan {
        Plan::Free => "Free",
        Plan::ProTrial => "Pro trial",
        Plan::Pro => "Pro",
        Plan::Owner => "Owner",
        Plan::Unknown => "Unknown plan",
    }
}

/// An RFC 3339 time as a local date, such as "30 December 2026".
fn date(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at)
        .map(|at| {
            at.with_timezone(&chrono::Local)
                .format("%-d %B %Y")
                .to_string()
        })
        .unwrap_or_else(|_| at.to_owned())
}

/// Where the plan stands, in a sentence.
fn standing(status: &Status) -> String {
    let end = status.expires_at.as_deref().map(date);
    let days = match status.days_left {
        Some(0) => " Today is the last day.".to_owned(),
        Some(1) => " 1 day left.".to_owned(),
        Some(days) => format!(" {days} days left."),
        None => String::new(),
    };
    match (status.plan, status.standing, end) {
        (Plan::Free, ..) if status.signup_closed() => "One profile on one machine, with every \
            feature but Connections. Pro adds more profiles, more machines and Connections with \
            other people."
            .into(),
        (Plan::Free, ..) => "One profile on one machine, with every feature but Connections. \
            Pro adds more profiles, more machines and Connections with other people. Sign up with your email \
            for a free month of Pro."
            .into(),
        (Plan::Owner, ..) => "The owner's licence. It doesn't end.".into(),
        (_, Standing::Expired, Some(end)) => format!(
            "Ended on {end}. Your main profile stays fully usable. Other profiles are locked and \
             signed out, and machines and Connections have stopped. Nothing was deleted: sign \
             up again to get them back."
        ),
        (_, Standing::Expired, None) => "Ended. Your main profile stays fully usable.".into(),
        (_, _, Some(end)) => format!("Ends on {end}.{days}"),
        (_, _, None) => "Active.".into(),
    }
}

/// What the plan allows, as label and value pairs.
fn limits(status: &Status) -> [(&'static str, String); 3] {
    let count = |limit: Option<u32>| limit.map_or("No limit".to_owned(), |n| n.to_string());
    [
        ("Profiles on this machine", count(status.limits.profiles)),
        ("Machines in a profile", count(status.limits.machines)),
        (
            "Connections",
            if status.limits.connections {
                "On"
            } else {
                "Off"
            }
            .to_owned(),
        ),
    ]
}

impl Render for Pro {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_code) {
            window.focus(&self.code.read(cx).focus.clone(), cx);
        }
        let (t, c) = (tokens(), colors());
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .child(ui::group_title(
                "Pro",
                "Agent Backbone checks the plan; nothing about it is kept in Agent Interface.",
            ));
        let status = match &self.load {
            Load::Loading => return body.child(ui::group_note("Reading the plan…")),
            Load::Absent => {
                return body.child(ui::group_note(
                    "Agent Backbone isn't installed, so there is no plan to show.",
                ));
            }
            Load::Failed(why) => {
                return body.child(ui::group_note(why.clone())).child(
                    div().child(
                        ui::button("pro-check-again", "Check again", ui::Button::Secondary)
                            .on_click(cx.listener(|page, _, _, cx| page.refresh(cx))),
                    ),
                );
            }
            Load::Ready(status) => status.clone(),
        };
        let row = |label: &'static str, value: SharedString| {
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s10))
                .h(px(t.size.group_row))
                .px(px(t.space.s14))
                .child(div().flex_1().text_color(c.text_2).child(label))
                .child(div().text_color(c.text).child(value))
        };
        let mut card = ui::group_card().child(row("Plan", plan_name(status.plan).into()));
        if let Some(email) = &status.email {
            card = card.child(row("Account", email.clone().into()));
        }
        for (label, value) in limits(&status) {
            card = card.child(row(label, value.into()));
        }
        body = body.child(card).child(ui::group_note(standing(&status)));
        if let Some(stale) = &self.stale {
            body = body.child(ui::group_note(stale.clone())).child(
                div().child(
                    ui::button("pro-check-again", "Check again", ui::Button::Secondary)
                        .on_click(cx.listener(|page, _, _, cx| page.refresh(cx))),
                ),
            );
        }
        if matches!(status.plan, Plan::ProTrial | Plan::Pro) && status.standing != Standing::Expired
        {
            body = body.child(ui::group_note(
                "When Pro ends, your main profile stays fully usable. Other profiles are locked \
                 and signed out, and machines and Connections stop. Nothing is deleted.",
            ));
        }
        let signed_up = status.account_id.is_some() || status.email.is_some();
        let mut actions = div().flex().items_center().gap(px(t.space.s8));
        match &self.step {
            Step::Idle if !status.is_pro() && status.signup_closed() => {
                body = body.child(ui::group_note("Pro sign-up isn't open yet."));
            }
            Step::Idle if !status.is_pro() => {
                actions = actions.child(
                    ui::button("pro-sign-up", "Sign up", ui::Button::Primary)
                        .on_click(cx.listener(|page, _, window, cx| page.begin(window, cx))),
                );
            }
            Step::Idle => {}
            Step::Email | Step::Code(_) => {
                let (field, label, id, action) = match &self.step {
                    Step::Email => (&self.email, "Email", "pro-send", "Send code"),
                    _ => (&self.code, "Code", "pro-verify", "Verify"),
                };
                let focused = field.read(cx).focus.is_focused(window);
                actions = actions
                    .child(div().text_color(c.text_2).child(label))
                    .child(
                        div()
                            .w(px(t.size.settings_nav))
                            .child(ui::setup_field(focused).child(field.clone())),
                    )
                    .child(if self.busy {
                        ui::busy_button(id, "Sending")
                    } else {
                        ui::button(id, action, ui::Button::Primary).on_click(cx.listener(
                            |page, _, window, cx| match page.step {
                                Step::Email => page.send(window, cx),
                                _ => page.verify(cx),
                            },
                        ))
                    });
                if !self.busy {
                    actions = actions.child(
                        ui::text_action("pro-cancel", "Cancel")
                            .on_click(cx.listener(|page, _, _, cx| page.cancel(cx))),
                    );
                }
                if matches!(self.step, Step::Code(_)) && !self.busy {
                    actions = actions.child(
                        ui::text_action("pro-resend", "New code")
                            .on_click(cx.listener(|page, _, window, cx| page.begin(window, cx))),
                    );
                }
            }
        }
        if signed_up && self.step == Step::Idle {
            let label = if self.forgetting {
                "Forget it: sign out and delete the account"
            } else {
                "Forget this account"
            };
            actions = actions.child(
                ui::button("pro-forget", label, ui::Button::Secondary)
                    .on_click(cx.listener(|page, _, _, cx| page.forget(cx))),
            );
            if self.forgetting && !self.busy {
                actions = actions.child(
                    ui::text_action("pro-forget-keep", "Keep it")
                        .on_click(cx.listener(|page, _, _, cx| page.cancel(cx))),
                );
            }
        }
        body = body.child(actions);
        if let Some(note) = &self.note {
            body = body.child(ui::group_note(note.clone()));
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::desktop::tests::write_test_script;

    const FREE_STATUS: &str = r#"{"plan":"free","state":"active","limits":{"profiles":1,"machines":1,"connections":false},"signup":"open"}"#;
    const TRIAL_STATUS: &str = r#"{"plan":"pro_trial","state":"active","days_left":30,"email":"alice@example.com","account_id":"acct-1","limits":{"profiles":null,"machines":null,"connections":true},"signup":"open"}"#;

    fn mount_pro<'a>(
        script_body: &str,
        cx: &'a mut TestAppContext,
    ) -> (
        tempfile::TempDir,
        gpui::Entity<Pro>,
        &'a mut VisualTestContext,
    ) {
        cx.executor().allow_parking();
        cx.executor().forbid_parking();
        let dir = tempfile::tempdir().unwrap();
        let script = write_test_script(dir.path(), "backbone", script_body);
        let client = Client::for_test(
            script,
            dir.path().to_path_buf(),
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        );
        let (view, vcx) = cx.add_window_view(move |window, cx| Pro::for_test(client, window, cx));
        vcx.refresh().unwrap();
        (dir, view, vcx)
    }

    fn wait_until(
        view: &gpui::Entity<Pro>,
        vcx: &mut VisualTestContext,
        check: impl Fn(&Pro) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            let _ = vcx.refresh();
            if view.read_with(vcx, |pro, _| check(pro)) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for Pro state");
            std::thread::yield_now();
        }
    }

    #[gpui::test]
    fn failed_refresh_preserves_loaded_plan_with_stale_notice(cx: &mut TestAppContext) {
        let marker_dir = tempfile::tempdir().unwrap();
        let flag = marker_dir.path().join("seen");
        let script = format!(
            "#!/bin/sh\nif [ -f '{flag}' ]; then\n  exit 3\nfi\ntouch '{flag}'\nprintf '%s\\n' '{TRIAL_STATUS}'\n",
            flag = flag.display(),
        );
        let (_dir, view, vcx) = mount_pro(&script, cx);
        wait_until(&view, vcx, |pro| matches!(pro.load, Load::Ready(_)));

        view.read_with(vcx, |pro, _| {
            assert!(matches!(
                &pro.load,
                Load::Ready(status) if status.plan == Plan::ProTrial
            ));
            assert_eq!(pro.stale, None);
        });

        view.update_in(vcx, |pro, _, cx| pro.refresh(cx));
        wait_until(&view, vcx, |pro| pro.stale.is_some());

        view.read_with(vcx, |pro, _| {
            assert!(matches!(
                &pro.load,
                Load::Ready(status) if status.plan == Plan::ProTrial
            ));
            assert!(
                pro.stale
                    .as_deref()
                    .is_some_and(|s| s.contains("service isn't running"))
            );
        });
    }

    #[gpui::test]
    fn invalid_email_is_refused_locally_without_invoking_backbone(cx: &mut TestAppContext) {
        let log_dir = tempfile::tempdir().unwrap();
        let log = log_dir.path().join("calls.log");
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\nprintf '%s\\n' '{FREE_STATUS}'\n",
            log = log.display(),
        );
        let (_dir, view, vcx) = mount_pro(&script, cx);
        wait_until(&view, vcx, |pro| matches!(pro.load, Load::Ready(_)));

        view.update_in(vcx, |pro, window, cx| pro.begin(window, cx));
        vcx.refresh().unwrap();
        vcx.simulate_input("not-an-email");
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        vcx.refresh().unwrap();

        view.read_with(vcx, |pro, _| {
            assert!(pro.step == Step::Email);
            assert!(!pro.busy);
            assert!(
                pro.note
                    .as_deref()
                    .is_some_and(|n| n.contains("Type the email address"))
            );
        });
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().collect::<Vec<_>>(), vec!["pro status --json"]);
    }

    #[gpui::test]
    fn sending_signup_code_and_verifying_updates_plan_status(cx: &mut TestAppContext) {
        Settings {
            terms: Some(("2026-01".into(), "2026-01-01T00:00:00Z".into())),
            ..Settings::default()
        }
        .apply();
        let state_dir = tempfile::tempdir().unwrap();
        let log = state_dir.path().join("calls.log");
        let verified = state_dir.path().join("verified");
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\ncase \"$2\" in\n  status)\n    if [ -f '{verified}' ]; then\n      printf '%s\\n' '{TRIAL_STATUS}'\n    else\n      printf '%s\\n' '{FREE_STATUS}'\n    fi\n    ;;\n  signup)\n    printf '{{}}\\n'\n    ;;\n  verify)\n    touch '{verified}'\n    printf '%s\\n' '{TRIAL_STATUS}'\n    ;;\n  *)\n    exit 1\n    ;;\nesac\n",
            log = log.display(),
            verified = verified.display(),
        );
        let (_dir, view, vcx) = mount_pro(&script, cx);
        wait_until(&view, vcx, |pro| matches!(pro.load, Load::Ready(_)));

        view.update_in(vcx, |pro, window, cx| pro.begin(window, cx));
        vcx.refresh().unwrap();
        vcx.simulate_input("alice@example.com");
        vcx.simulate_keystrokes("enter");
        wait_until(&view, vcx, |pro| {
            !pro.busy && pro.step == Step::Code("alice@example.com".into())
        });

        // render() focuses the code input when focus_code is set.
        vcx.simulate_input("123 456");
        vcx.simulate_keystrokes("enter");
        wait_until(&view, vcx, |pro| {
            !pro.busy
                && pro.step == Step::Idle
                && matches!(&pro.load, Load::Ready(s) if s.plan == Plan::ProTrial)
        });

        view.read_with(vcx, |pro, _| {
            assert!(matches!(
                &pro.load,
                Load::Ready(s) if s.plan == Plan::ProTrial && s.email.as_deref() == Some("alice@example.com")
            ));
        });
        let calls = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = calls.lines().collect();
        assert!(lines.contains(&"pro signup --json alice@example.com --terms-version 2026-01 --terms-accepted-at 2026-01-01T00:00:00Z"));
        assert!(lines.contains(&"pro verify --json alice@example.com 123456"));
    }

    #[gpui::test]
    fn backbone_refusal_during_verify_surfaces_formatted_refusal_note(cx: &mut TestAppContext) {
        Settings {
            terms: Some(("2026-01".into(), "2026-01-01T00:00:00Z".into())),
            ..Settings::default()
        }
        .apply();
        let script = format!(
            "#!/bin/sh\ncase \"$2\" in\n  status) printf '%s\\n' '{FREE_STATUS}' ;;\n  signup) printf '{{}}\\n' ;;\n  verify) printf '{{\"detail\":{{\"code\":\"invalid_code\",\"tries_left\":2}}}}\\n'; exit 1 ;;\n  *) exit 1 ;;\nesac\n",
        );
        let (_dir, view, vcx) = mount_pro(&script, cx);
        wait_until(&view, vcx, |pro| matches!(pro.load, Load::Ready(_)));

        view.update_in(vcx, |pro, window, cx| pro.begin(window, cx));
        vcx.refresh().unwrap();
        vcx.simulate_input("alice@example.com");
        vcx.simulate_keystrokes("enter");
        wait_until(&view, vcx, |pro| {
            !pro.busy && pro.step == Step::Code("alice@example.com".into())
        });

        vcx.simulate_input("999999");
        vcx.simulate_keystrokes("enter");
        wait_until(&view, vcx, |pro| {
            !pro.busy
                && pro
                    .note
                    .as_deref()
                    .is_some_and(|n| n.contains("2 tries left"))
        });

        view.read_with(vcx, |pro, _| {
            assert!(pro.step == Step::Code("alice@example.com".into()));
            assert_eq!(
                pro.note.as_deref(),
                Some("That code isn't right. 2 tries left.")
            );
        });
    }

    #[gpui::test]
    fn forget_requires_second_confirming_click_before_invoking_backbone(cx: &mut TestAppContext) {
        let state_dir = tempfile::tempdir().unwrap();
        let log = state_dir.path().join("calls.log");
        let forgotten = state_dir.path().join("forgotten");
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\ncase \"$2\" in\n  status)\n    if [ -f '{forgotten}' ]; then\n      printf '%s\\n' '{FREE_STATUS}'\n    else\n      printf '%s\\n' '{TRIAL_STATUS}'\n    fi\n    ;;\n  forget)\n    touch '{forgotten}'\n    printf '{{}}\\n'\n    ;;\n  *)\n    exit 1\n    ;;\nesac\n",
            log = log.display(),
            forgotten = forgotten.display(),
        );
        let (_dir, view, vcx) = mount_pro(&script, cx);
        wait_until(&view, vcx, |pro| matches!(pro.load, Load::Ready(_)));

        // First click arms forgetting without invoking the CLI.
        view.update_in(vcx, |pro, _, cx| pro.forget(cx));
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        view.read_with(vcx, |pro, _| {
            assert!(pro.forgetting);
            assert!(!pro.busy);
        });
        let before = std::fs::read_to_string(&log).unwrap();
        assert!(!before.contains("pro forget"));

        // Second click sends `pro forget --json` and refreshes to Free.
        view.update_in(vcx, |pro, _, cx| pro.forget(cx));
        wait_until(&view, vcx, |pro| {
            !pro.busy && matches!(&pro.load, Load::Ready(s) if s.plan == Plan::Free)
        });

        view.read_with(vcx, |pro, _| {
            assert!(!pro.forgetting);
            assert!(
                pro.note
                    .as_deref()
                    .is_some_and(|n| n.contains("account was deleted"))
            );
        });
        let after = std::fs::read_to_string(&log).unwrap();
        assert!(after.lines().any(|line| line == "pro forget --json"));
    }
}
