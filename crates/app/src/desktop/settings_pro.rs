//! Settings › Pro: the plan Agent Backbone reports, and signing in on the
//! website, which Agent Backbone carries out. Agent Backbone holds the licence
//! and enforces every limit; this page only shows them and asks it to sign in.
use super::{
    components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField},
};
use crate::profiles::{Client, Error, ProFailure};
use agent_interface_roster::pro::{
    Code, Feature, LoginStart, LoginState, LoginStatus, Plan, Refusal, Standing, Status,
};
use gpui::{
    BackgroundExecutor, Context, Entity, SharedString, Subscription, Task, Window, div, prelude::*,
    px,
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// Whether a `pro` request is under way, wherever it was started.
static RUNNING: AtomicBool = AtomicBool::new(false);

enum Load {
    Loading,
    /// Agent Backbone is not installed: no `backbone` command was found.
    Absent,
    Failed(SharedString),
    Ready(Status),
}

enum Step {
    Idle,
    /// A sign-in waits on the browser.
    Waiting(Login),
    /// A sign-in did not finish; the note says why.
    Ended,
}

/// A sign-in under way. Dropping it, by Cancel or with the page, stops its
/// polling and asks Agent Backbone to cancel it, unless it has ended.
struct Login {
    id: String,
    url: String,
    client: Client,
    executor: BackgroundExecutor,
    /// Whether Agent Backbone may still be waiting on it.
    armed: bool,
    /// Whether the field for a one-time code is shown.
    pasting: bool,
    _poll: Task<()>,
}

impl Drop for Login {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (client, id) = (self.client.clone(), std::mem::take(&mut self.id));
        self.executor
            .spawn(async move {
                let _ = client.pro(&["login", "cancel", "--json", &id], None, &|| true);
            })
            .detach();
    }
}

pub(super) struct Pro {
    client: Option<Client>,
    load: Load,
    step: Step,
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
    _events: Vec<Subscription>,
}

impl Pro {
    /// Whether a sign-in waits on the browser: closing the page cancels it.
    pub fn signing_in(&self) -> bool {
        matches!(&self.step, Step::Waiting(login) if login.armed)
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(None, window, cx)
    }

    #[cfg(test)]
    fn for_test(client: Client, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(Some(client), window, cx)
    }

    fn build(client: Option<Client>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let code = cx
            .new(|cx| NameField::bare("", window, cx).with_limit(super::profile_join::CODE_LIMIT));
        let events = vec![cx.subscribe_in(&code, window, |page, _, event, _, cx| {
            if let NameEvent::Save = event {
                page.complete(cx);
            }
        })];
        let mut page = Self {
            client,
            load: Load::Loading,
            step: Step::Idle,
            code,
            busy: false,
            note: None,
            forgetting: false,
            reads: 0,
            stale: None,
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

    /// Starts signing in on the website: opens it in the browser, then
    /// asks Agent Backbone once a second how it stands.
    fn start(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        // Until it is under way, a refusal offers to try again.
        self.step = Step::Ended;
        self.run(
            vec!["login".into(), "start".into(), "--json".into()],
            None,
            cx,
            |page, body, cx| {
                let (Some(start), Some(client)) = (LoginStart::parse(body), page.client.clone())
                else {
                    page.note = Some(unavailable(&ProFailure::Failed(Error::CommandFailed)));
                    return;
                };
                cx.open_url(&start.authorize_url);
                let (poller, id) = (client.clone(), start.login_id.clone());
                let poll = cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let (client, id) = (poller.clone(), id.clone());
                        let result = cx
                            .background_executor()
                            .spawn(async move {
                                client.pro(&["login", "status", "--json", &id], None, &|| true)
                            })
                            .await;
                        if this
                            .update(cx, |page, cx| page.polled(result, cx))
                            .unwrap_or(true)
                        {
                            break;
                        }
                    }
                });
                page.step = Step::Waiting(Login {
                    id: start.login_id,
                    url: start.authorize_url,
                    client,
                    executor: cx.background_executor().clone(),
                    armed: true,
                    pasting: false,
                    _poll: poll,
                });
            },
        );
    }

    /// Shows how the sign-in stands; whether it has ended.
    fn polled(&mut self, result: Result<Vec<u8>, ProFailure>, cx: &mut Context<Self>) -> bool {
        let Step::Waiting(login) = &mut self.step else {
            return true;
        };
        // A poll that can't be read, or fails without a refusal, is tried
        // again: the person may still be signing in on the website.
        let login_status = match result {
            Ok(body) => match LoginStatus::parse(&body) {
                Some(login_status) => Ok(login_status),
                None => return false,
            },
            Err(ProFailure::Refused(refusal)) => Err(refusal),
            Err(_) => return false,
        };
        let note = match login_status {
            Ok(LoginStatus {
                state: LoginState::Pending | LoginState::Unknown,
                ..
            }) => return false,
            Ok(LoginStatus {
                state: LoginState::Completed,
                status,
                ..
            }) => {
                login.armed = false;
                self.step = Step::Idle;
                self.note = None;
                match status {
                    Some(status) => {
                        // A read started earlier may still say Free.
                        self.reads += 1;
                        super::pro_banner::show(&status, cx);
                        self.stale = None;
                        self.load = Load::Ready(status);
                    }
                    None => self.refresh(cx),
                }
                None
            }
            Ok(LoginStatus {
                state: LoginState::Cancelled,
                ..
            }) => {
                login.armed = false;
                self.step = Step::Idle;
                self.note = None;
                None
            }
            Ok(LoginStatus {
                error: Some(error), ..
            }) => {
                login.armed = false;
                Some(refused(&error).into())
            }
            Ok(LoginStatus {
                state: LoginState::Expired,
                ..
            }) => {
                login.armed = false;
                Some("The sign-in timed out.".into())
            }
            Ok(_) => {
                login.armed = false;
                Some(unavailable(&ProFailure::Failed(Error::CommandFailed)))
            }
            // Agent Backbone no longer knows this sign-in.
            Err(refusal) => {
                login.armed = false;
                Some(refused(&refusal).into())
            }
        };
        if let Some(note) = note {
            self.step = Step::Ended;
            self.note = Some(note);
        }
        self.code.update(cx, |field, cx| field.clear(cx));
        cx.notify();
        true
    }

    /// Shows the field for the one-time code the website offers when the
    /// browser can't hand the sign-in back.
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Step::Waiting(login) = &mut self.step {
            login.pasting = true;
            window.focus(&self.code.read(cx).focus.clone(), cx);
            cx.notify();
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.forgetting = false;
        // Dropping a sign-in under way cancels it. It may have completed in
        // the browser a moment ago, so read the plan again.
        if matches!(
            std::mem::replace(&mut self.step, Step::Idle),
            Step::Waiting(_)
        ) {
            self.refresh(cx);
        }
        self.note = None;
        self.code.update(cx, |field, cx| field.clear(cx));
        cx.notify();
    }

    /// Finishes signing in with the one-time code the website shows, passed
    /// to Agent Backbone on its stdin.
    fn complete(&mut self, cx: &mut Context<Self>) {
        let Step::Waiting(login) = &self.step else {
            return;
        };
        if self.busy || self.code.read(cx).composing() {
            return;
        }
        let code = self.code.read(cx).value().trim().to_owned();
        if code.is_empty() {
            return;
        }
        let arguments = vec![
            "login".into(),
            "complete".into(),
            "--json".into(),
            login.id.clone(),
            "--code-stdin".into(),
        ];
        self.run(arguments, Some(code.into_bytes()), cx, |page, body, cx| {
            if let Step::Waiting(login) = &mut page.step {
                login.armed = false;
            }
            page.step = Step::Idle;
            page.code.update(cx, |field, cx| field.clear(cx));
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
        self.run(
            vec!["forget".into(), "--json".into()],
            None,
            cx,
            |page, _, _| {
                page.note =
                    Some("The account was deleted, and Pro removed from this machine.".into());
                // Its plan is gone: show none until the next read says what is.
                page.load = Load::Loading;
            },
        );
    }

    /// Runs `backbone pro ARGUMENTS` with `input` on its stdin, then `done`
    /// with its body, or shows why it was refused. The status is read again
    /// afterwards either way.
    fn run(
        &mut self,
        arguments: Vec<String>,
        input: Option<Vec<u8>>,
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
            let result = client.pro(&arguments, input.as_deref(), &|| true);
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
        Code::InvalidCode => "That code isn't right.".into(),
        Code::RateLimited => "Too many tries. Try again later.".into(),
        Code::SignupClosed => "Pro sign-up isn't open yet.".into(),
        Code::SignupUnavailable => {
            "Agent Backbone couldn't reach the sign-up service. Check the connection and try again."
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
        (Plan::Free, ..) => "One profile on one machine, with every feature but Connections. \
            Pro adds more profiles, more machines, and sharing and Connections with other people."
            .into(),
        (Plan::Owner, ..) => "The owner's licence. It doesn't end.".into(),
        (_, Standing::Expired, Some(end)) => format!(
            "Ended on {end}. Your main profile stays fully usable. Other profiles are locked and \
             signed out, and machines and Connections have stopped. Nothing was deleted: choose \
             Upgrade / Sign in to get them back."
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
        let mut paste = None;
        match &self.step {
            Step::Idle | Step::Ended if !status.is_pro() && status.signup_closed() => {
                body = body.child(ui::group_note("Pro sign-up isn't open yet."));
            }
            Step::Idle | Step::Ended if !status.is_pro() => {
                let label = if matches!(self.step, Step::Ended) && !self.busy {
                    "Try again"
                } else {
                    "Upgrade / Sign in"
                };
                body = body.child(ui::group_note(
                    "7-day free trial; Founding Members who start by December 31, 2026 get one \
                     month; no credit card",
                ));
                actions = actions.child(if self.busy {
                    ui::busy_button("pro-sign-in", label)
                } else {
                    ui::button("pro-sign-in", label, ui::Button::Primary)
                        .on_click(cx.listener(|page, _, _, cx| page.start(cx)))
                });
            }
            Step::Idle | Step::Ended => {}
            Step::Waiting(login) => {
                body = body.child(ui::group_note("Finish signing in in your browser…"));
                let url = login.url.clone();
                actions = actions.child(
                    ui::button(
                        "pro-open-browser",
                        "Open browser again",
                        ui::Button::Secondary,
                    )
                    .on_click(move |_, _, cx| cx.open_url(&url)),
                );
                // Cancel waits while a pasted code is being checked.
                if !self.busy {
                    actions = actions.child(
                        ui::text_action("pro-cancel", "Cancel")
                            .on_click(cx.listener(|page, _, _, cx| page.cancel(cx))),
                    );
                }
                let row = div().flex().items_center().gap(px(t.space.s8));
                paste = Some(if login.pasting {
                    let focused = self.code.read(cx).focus.is_focused(window);
                    row.child(div().text_color(c.text_2).child("Code"))
                        .child(
                            div()
                                .w(px(t.size.settings_nav))
                                .child(ui::setup_field(focused).child(self.code.clone())),
                        )
                        .child(if self.busy {
                            ui::busy_button("pro-verify", "Verify")
                        } else {
                            ui::button("pro-verify", "Verify", ui::Button::Primary)
                                .on_click(cx.listener(|page, _, _, cx| page.complete(cx)))
                        })
                } else {
                    row.child(
                        ui::text_action("pro-paste", "Paste a one-time code")
                            .on_click(cx.listener(|page, _, window, cx| page.paste(window, cx))),
                    )
                });
            }
        }
        if signed_up && !matches!(self.step, Step::Waiting(_)) {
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
        body = body.child(actions).children(paste);
        if let Some(note) = &self.note {
            body = body.child(ui::group_note(note.clone()));
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::desktop::tests::{allow_external_wakes, write_test_script};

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
        allow_external_wakes(cx);
        let dir = tempfile::tempdir().unwrap();
        let script = write_test_script(dir.path(), "backbone", script_body);
        let client = Client::for_test(
            script,
            dir.path().to_path_buf(),
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        );
        let (view, vcx) = cx.add_window_view(move |window, cx| Pro::for_test(client, window, cx));
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        (dir, view, vcx)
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

        view.read_with(vcx, |pro, _| {
            assert!(matches!(
                &pro.load,
                Load::Ready(status) if status.plan == Plan::ProTrial
            ));
            assert_eq!(pro.stale, None);
        });

        view.update_in(vcx, |pro, _, cx| pro.refresh(cx));
        vcx.run_until_parked();
        vcx.refresh().unwrap();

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

    /// A fake `backbone` for signing in, logging each call's arguments in
    /// `dir/calls.log` and the code it was given on stdin in `dir/stdin`.
    /// `poll` is the shell that answers `login status`, with the login's ID
    /// in `$5`; touching `dir/done` makes `status` report the trial.
    fn sign_in_script(dir: &std::path::Path, poll: &str) -> String {
        let dir = dir.display();
        format!(
            "#!/bin/sh\necho \"$*\" >> '{dir}/calls.log'\ncase \"$2 $3\" in\n\
             \x20 'status --json') if [ -f '{dir}/done' ]; then printf '%s\\n' '{TRIAL_STATUS}'; \
             else printf '%s\\n' '{FREE_STATUS}'; fi ;;\n\
             \x20 'login start') n=$(( $(cat '{dir}/n' 2>/dev/null || echo 0) + 1 )); echo $n > '{dir}/n'; \
             printf '{{\"login_id\":\"login-%s\",\"authorize_url\":\"https://example.com/sign-in/%s\",\
             \"expires_at\":\"2026-12-09T12:10:00Z\"}}\\n' $n $n ;;\n\
             \x20 'login status') {poll} ;;\n\
             \x20 'login cancel') printf '{{\"cancelled\":true}}\\n' ;;\n\
             \x20 'login complete') cat > '{dir}/stdin'; touch '{dir}/done'; printf '%s\\n' '{TRIAL_STATUS}' ;;\n\
             \x20 *) exit 1 ;;\nesac\n"
        )
    }

    fn calls(dir: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("calls.log"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn polls(dir: &std::path::Path) -> usize {
        calls(dir)
            .iter()
            .filter(|call| call.starts_with("pro login status"))
            .count()
    }

    fn tick(vcx: &mut VisualTestContext) {
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        vcx.run_until_parked();
    }

    const PENDING: &str =
        r#"printf '{"login_id":"%s","state":"pending","status":null,"error":null}\n' "$5""#;

    #[gpui::test]
    fn signing_in_opens_the_browser_polls_and_shows_the_new_plan(cx: &mut TestAppContext) {
        let state = tempfile::tempdir().unwrap();
        let dir = state.path().display();
        let poll = format!(
            "if [ -f '{dir}/polled' ]; then touch '{dir}/done'; \
             printf '{{\"login_id\":\"%s\",\"state\":\"completed\",\"status\":%s,\"error\":null}}\\n' \"$5\" '{TRIAL_STATUS}'; \
             else touch '{dir}/polled'; {PENDING}; fi"
        );
        let (_dir, view, vcx) = mount_pro(&sign_in_script(state.path(), &poll), cx);

        view.update_in(vcx, |pro, _, cx| pro.start(cx));
        vcx.run_until_parked();
        assert_eq!(
            vcx.opened_url().as_deref(),
            Some("https://example.com/sign-in/1")
        );
        view.read_with(vcx, |pro, _| assert!(matches!(pro.step, Step::Waiting(_))));

        tick(vcx);
        view.read_with(vcx, |pro, _| assert!(matches!(pro.step, Step::Waiting(_))));
        tick(vcx);
        view.read_with(vcx, |pro, _| {
            assert!(matches!(pro.step, Step::Idle));
            assert!(matches!(
                &pro.load,
                Load::Ready(s) if s.plan == Plan::ProTrial && s.email.as_deref() == Some("alice@example.com")
            ));
        });

        tick(vcx);
        assert_eq!(polls(state.path()), 2);
        let calls = calls(state.path());
        assert!(calls.contains(&"pro login start --json".to_owned()));
        assert!(calls.contains(&"pro login status --json login-1".to_owned()));
        assert!(
            !calls
                .iter()
                .any(|call| call.starts_with("pro login cancel"))
        );
    }

    #[gpui::test]
    fn cancel_cancels_the_login_and_stops_polling(cx: &mut TestAppContext) {
        let state = tempfile::tempdir().unwrap();
        let (_dir, view, vcx) = mount_pro(&sign_in_script(state.path(), PENDING), cx);

        view.update_in(vcx, |pro, _, cx| pro.start(cx));
        vcx.run_until_parked();
        tick(vcx);
        view.update_in(vcx, |pro, _, cx| pro.cancel(cx));
        vcx.run_until_parked();
        view.read_with(vcx, |pro, _| assert!(matches!(pro.step, Step::Idle)));

        tick(vcx);
        tick(vcx);
        assert_eq!(polls(state.path()), 1);
        assert!(calls(state.path()).contains(&"pro login cancel --json login-1".to_owned()));
    }

    #[gpui::test]
    fn a_pasted_code_reaches_backbone_on_stdin_only(cx: &mut TestAppContext) {
        let state = tempfile::tempdir().unwrap();
        let (_dir, view, vcx) = mount_pro(&sign_in_script(state.path(), PENDING), cx);

        view.update_in(vcx, |pro, _, cx| pro.start(cx));
        vcx.run_until_parked();
        view.update_in(vcx, |pro, window, cx| pro.paste(window, cx));
        vcx.refresh().unwrap();
        vcx.simulate_input("  K7Q-29X  ");
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();

        view.read_with(vcx, |pro, _| {
            assert!(matches!(pro.step, Step::Idle));
            assert!(matches!(&pro.load, Load::Ready(s) if s.plan == Plan::ProTrial));
        });
        assert_eq!(
            std::fs::read_to_string(state.path().join("stdin")).unwrap(),
            "K7Q-29X"
        );
        // A finished sign-in is not cancelled, and is no longer polled.
        tick(vcx);
        let calls = calls(state.path());
        assert!(calls.contains(&"pro login complete --json login-1 --code-stdin".to_owned()));
        assert!(!calls.iter().any(|call| call.contains("K7Q")));
        assert!(
            !calls
                .iter()
                .any(|call| call.starts_with("pro login cancel"))
        );
        assert_eq!(polls(state.path()), 0);
    }

    #[gpui::test]
    fn a_failed_expired_or_refused_login_says_why_and_offers_to_try_again(cx: &mut TestAppContext) {
        let state = tempfile::tempdir().unwrap();
        let poll = r#"case "$5" in
  login-1) printf '{"login_id":"login-1","state":"failed","status":null,"error":{"code":"access_denied","message":"Sign-in was declined in the browser."}}\n' ;;
  login-2) printf '{"login_id":"login-2","state":"expired","status":null,"error":null}\n' ;;
  *) printf '{"detail":{"code":"rate_limited","message":"Slow down."}}\n'; exit 1 ;;
esac"#;
        let (_dir, view, vcx) = mount_pro(&sign_in_script(state.path(), poll), cx);

        for expected in [
            "Sign-in was declined in the browser.",
            "The sign-in timed out.",
            "Too many tries. Try again later.",
        ] {
            view.update_in(vcx, |pro, _, cx| pro.start(cx));
            vcx.run_until_parked();
            tick(vcx);
            view.read_with(vcx, |pro, _| {
                assert!(matches!(pro.step, Step::Ended));
                assert_eq!(pro.note.as_deref(), Some(expected));
            });
        }
        assert!(
            !calls(state.path())
                .iter()
                .any(|call| call.starts_with("pro login cancel"))
        );
    }

    #[gpui::test]
    fn a_poll_that_fails_for_a_moment_keeps_the_sign_in_going(cx: &mut TestAppContext) {
        let state = tempfile::tempdir().unwrap();
        let (_dir, view, vcx) = mount_pro(&sign_in_script(state.path(), "exit 3"), cx);

        view.update_in(vcx, |pro, _, cx| pro.start(cx));
        vcx.run_until_parked();
        tick(vcx);
        tick(vcx);
        view.read_with(vcx, |pro, _| assert!(matches!(pro.step, Step::Waiting(_))));
        assert_eq!(polls(state.path()), 2);
        assert!(
            !calls(state.path())
                .iter()
                .any(|call| call.starts_with("pro login cancel"))
        );
    }

    #[gpui::test]
    fn closing_the_page_cancels_the_login_and_stops_polling(cx: &mut TestAppContext) {
        let state = tempfile::tempdir().unwrap();
        let (_dir, view, vcx) = mount_pro(&sign_in_script(state.path(), PENDING), cx);

        view.update_in(vcx, |pro, _, cx| pro.start(cx));
        vcx.run_until_parked();
        tick(vcx);
        drop(view);
        vcx.update(|window, _| window.remove_window());
        vcx.run_until_parked();

        tick(vcx);
        tick(vcx);
        assert_eq!(polls(state.path()), 1);
        assert!(calls(state.path()).contains(&"pro login cancel --json login-1".to_owned()));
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
        vcx.run_until_parked();
        vcx.refresh().unwrap();

        view.read_with(vcx, |pro, _| {
            assert!(!pro.busy);
            assert!(matches!(&pro.load, Load::Ready(s) if s.plan == Plan::Free));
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
