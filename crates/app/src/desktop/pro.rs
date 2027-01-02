//! Pro, app-wide: the plan Agent Interface Core reports, the one browser sign-in,
//! and the action a person reached for before they had Pro. Agent Interface Core
//! holds the licence, the offer and every limit; the app shows them and
//! never works one out. Nothing about the plan is kept in Agent Interface:
//! the action held for after sign-in lives in memory only.
//!
//! Every surface that reaches a Pro feature draws [`card`] from this one
//! [`Session`], so a sign-in started in a popover goes on after it closes,
//! and the surface that held an action carries it on once Pro is on.
use super::{
    giving_up::{self, Cancel, Reply},
    name::{NameEvent, NameField},
};
use crate::profiles::{Client, Error, ProFailure};
use agent_interface_roster::pro::{
    Code, LoginStart, LoginState, LoginStatus, OfferKind, Plan, Refusal, Standing, Status,
};
use gpui::{
    App, AppContext as _, BackgroundExecutor, Context, Entity, EventEmitter, Global, SharedString,
    Task, Window,
};
use std::{rc::Rc, time::Duration};

mod banner;
mod card;
pub(super) mod copy;
#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests;

pub use banner::{asks_for_code, band};
pub(super) use card::{
    Actions, Gate, Hook, Tone, card, failed, frame, head, keep, line, offer, sign_in, tag,
};

/// How often the plan is read again while the app runs.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// How long the banner says Pro was kept or is back.
const FLASH: Duration = Duration::from_secs(5);

/// What the banner says for a few seconds when the plan moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Flash {
    /// Pro was about to end and goes on: until when, if it ends.
    Kept(Option<String>),
    /// Pro had ended and is back: how many profiles were locked.
    Back(Option<u32>),
}

/// Where reading the plan stands.
pub(super) enum Load {
    Loading,
    /// Agent Interface Core is not installed: no `agent-interface` command was found.
    Absent,
    /// The plan could not be read: why, and whether Core could not be reached.
    Failed {
        reason: SharedString,
        unreachable: bool,
    },
    Ready(Status),
}

/// Where the one sign-in stands.
pub(super) enum Step {
    Idle,
    /// Asking Agent Interface Core to start it, before the browser opens.
    Starting,
    /// Waiting for the browser, or for a pasted code to be checked.
    Waiting(Login),
    /// Signed in with Pro on: the held action runs now.
    Resuming,
    /// Signed in with Pro on, and the held action waits for one click: its
    /// surface was closed, or the person had cancelled meanwhile.
    Ready,
    /// It did not finish: why, in Agent Interface Core's words or ours.
    Failed(SharedString),
}

/// A sign-in under way. Dropping it, by Cancel or a new sign-in, stops its
/// polling and asks Agent Interface Core to cancel it, unless it has ended.
pub(super) struct Login {
    id: String,
    pub url: String,
    client: Client,
    executor: BackgroundExecutor,
    /// Whether Agent Interface Core may still be waiting on it.
    armed: bool,
    /// Whether the field for a one-time code is shown.
    pub pasting: bool,
    /// A pasted code is being checked.
    pub verifying: bool,
    /// Why the last pasted code was refused.
    pub refused: Option<SharedString>,
    _poll: Task<()>,
}

impl Drop for Login {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let cancel = cancel_login(self.client.clone(), std::mem::take(&mut self.id));
        let held = giving_up::Held::hold();
        self.executor
            .spawn(async move {
                cancel();
                drop(held);
            })
            .detach();
    }
}

/// Asks Agent Interface Core to cancel the sign-in `id`.
fn cancel_login(client: Client, id: String) -> Cancel {
    Box::new(move || {
        let _ = client.pro(&["login", "cancel", "--json", &id], None, &|| true);
    })
}

/// Said to every surface: the held action whose key this is may run now.
/// The one that holds it claims it with [`Session::resuming`].
pub(super) struct Resume(pub SharedString);

pub(super) struct Session {
    client: Option<Client>,
    pub load: Load,
    pub step: Step,
    /// The action a person reached for, held until Pro is on: in memory only.
    pub pending: Option<Gate>,
    /// Why the plan shown could not be read again, so it may be out of date.
    pub stale: Option<SharedString>,
    /// What the last account action did, or why it was refused.
    pub note: Option<SharedString>,
    /// A `pro` command is under way: one at a time.
    pub busy: bool,
    /// The banner was closed on this phase and day count, until either moves.
    pub dismissed: Option<(Phase, Option<u32>)>,
    /// What the banner says for a few seconds after Pro came back or went on.
    pub flash: Option<Flash>,
    flash_timer: Option<Task<()>>,
    /// Pro ended while the app ran: the banner says so once.
    pub ended_here: bool,
    /// Each status read's number; only the latest one is shown.
    reads: u64,
    /// The answer to the last start; one cancelled meanwhile is let go.
    asked: Option<Reply>,
}

impl EventEmitter<Resume> for Session {}

struct Shared(Entity<Session>);
impl Global for Shared {}

/// The app's session, made on first use; its first read starts then.
pub(super) fn session(cx: &mut App) -> Entity<Session> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let session = cx.new(|cx| Session::new(None, cx));
    cx.set_global(Shared(session.clone()));
    session
}

/// Makes the app's session ask Agent Interface Core through `client`.
#[cfg(test)]
pub(super) fn use_session(client: Client, cx: &mut App) -> Entity<Session> {
    let session = cx.new(|cx| Session::new(Some(client), cx));
    cx.set_global(Shared(session.clone()));
    session
}

/// The app's session, if one was made: for drawing, which can't make one.
pub(super) fn read(cx: &App) -> Option<&Session> {
    Some(cx.try_global::<Shared>()?.0.read(cx))
}

/// Gives up the sign-in held for `key`, if one is.
pub(super) fn let_go(key: &str, cx: &mut App) {
    if read(cx).is_some_and(|s| s.holds(key)) {
        session(cx).update(cx, |s, cx| {
            s.cancel(cx);
            s.release(cx);
        });
    }
}

/// A surface dropped: lets go of the action held for a key `owned` names,
/// if one is, so the session never waits on it. A sign-in under way is the
/// session's and goes on.
pub(super) fn drop_held(owned: impl Fn(&str) -> bool, cx: &mut App) {
    if read(cx)
        .and_then(|s| s.pending.as_ref())
        .is_some_and(|p| owned(&p.key))
    {
        session(cx).update(cx, |s, cx| s.release(cx));
    }
}

/// Where the plan stands for a person without Pro on: `None` while it is
/// unread, and while Pro is on, when no Pro moment shows.
pub(super) fn without(cx: &App) -> Option<(Phase, &Status)> {
    let status = read(cx)?.status()?;
    let phase = phase(status);
    (!matches!(phase, Phase::On | Phase::Ending)).then_some((phase, status))
}

/// Whether one more profile needs Pro: the plan allows one, and Pro isn't on.
pub(super) fn one_profile(cx: &App) -> bool {
    without(cx).is_some_and(|(_, status)| status.limits.profiles == Some(1))
}

/// Whether one more machine needs Pro: the plan allows one, and Pro isn't on.
pub(super) fn one_machine(cx: &App) -> bool {
    without(cx).is_some_and(|(_, status)| status.limits.machines == Some(1))
}

/// Reads the plan now and every few hours while the app runs.
pub fn start(cx: &mut App) {
    let session = session(cx).downgrade();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(EVERY).await;
            if session.update(cx, |s, cx| s.refresh(cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// A Pro card button's callback, run on `cx`'s entity while it stays live.
pub(super) fn hook<T: 'static>(
    cx: &mut Context<T>,
    act: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> Hook {
    let this = cx.entity().downgrade();
    Rc::new(move |_, cx| {
        let _ = this.update(cx, |this, cx| act(this, cx));
    })
}

/// A field for the one-time code. Enter verifies it with the session.
pub(super) fn code_field<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<NameField> {
    let field = cx.new(|cx| NameField::bare("", window, cx));
    cx.subscribe(&field, |_, field, event, cx| {
        if let NameEvent::Save = event {
            let field = field.clone();
            session(cx).update(cx, |s, cx| s.complete(&field, cx));
        }
    })
    .detach();
    field
}

impl Session {
    pub(super) fn new(client: Option<Client>, cx: &mut Context<Self>) -> Self {
        let mut session = Self {
            client,
            load: Load::Loading,
            step: Step::Idle,
            pending: None,
            stale: None,
            note: None,
            busy: false,
            dismissed: None,
            flash: None,
            flash_timer: None,
            ended_here: false,
            reads: 0,
            asked: None,
        };
        giving_up::on_quit(cx, Self::give_up);
        session.refresh(cx);
        session
    }

    /// The app quits: a sign-in that starts or waits is cancelled. One whose
    /// code is being checked is left to finish, also as the session drops
    /// after this: so it is disarmed either way.
    fn give_up(&mut self) {
        if let Some(reply) = self.asked.take() {
            reply.give_up();
        }
        if let Step::Waiting(login) = &mut self.step
            && std::mem::take(&mut login.armed)
            && !login.verifying
        {
            let cancel = cancel_login(login.client.clone(), login.id.clone());
            giving_up::cancel_in_background(cancel);
        }
    }

    /// The plan, once read.
    pub fn status(&self) -> Option<&Status> {
        match &self.load {
            Load::Ready(status) => Some(status),
            _ => None,
        }
    }

    /// Whether the plan read says Pro is on.
    pub fn is_pro(&self) -> bool {
        self.status().is_some_and(Status::is_pro)
    }

    /// Whether a sign-in is under way.
    pub fn signing_in(&self) -> bool {
        matches!(self.step, Step::Starting | Step::Waiting(_))
    }

    /// Holds `pending`'s action for after sign-in, unless another action is held
    /// while its sign-in is under way or its resumption runs.
    pub fn hold(&mut self, pending: Gate, cx: &mut Context<Self>) {
        if self.pending.is_some() && (self.signing_in() || matches!(self.step, Step::Resuming)) {
            return;
        }
        if matches!(self.step, Step::Ready | Step::Failed(_)) {
            self.step = Step::Idle;
        }
        self.pending = Some(pending);
        cx.notify();
    }

    /// Whether `key` is the held action.
    pub fn holds(&self, key: &str) -> bool {
        self.pending.as_ref().is_some_and(|p| p.key == key)
    }

    /// Lets go of the held action: Not now, or its surface carried it out.
    pub fn release(&mut self, cx: &mut Context<Self>) {
        self.pending = None;
        if matches!(self.step, Step::Ready | Step::Resuming | Step::Failed(_)) {
            self.step = Step::Idle;
        }
        cx.notify();
    }

    /// The surface holding the action claims it and runs it now.
    pub fn resuming(&mut self, cx: &mut Context<Self>) {
        self.step = Step::Resuming;
        cx.notify();
    }

    /// The held action ran: on success it is let go; refused, the card says
    /// Agent Interface Core's sentence and keeps it.
    pub fn resumed(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => self.release(cx),
            Err(reason) => {
                self.step = Step::Failed(reason.into());
                cx.notify();
            }
        }
    }

    /// Reads the plan again. A read started earlier is then ignored, and a
    /// failed read keeps the plan already shown.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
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
            let _ = this.update(cx, |session, cx| {
                if session.reads != read {
                    return;
                }
                match result {
                    None => session.load = Load::Absent,
                    Some((client, status)) => {
                        session.client = Some(client);
                        match status {
                            Ok(status) => session.show(status, cx),
                            Err(failure) if matches!(session.load, Load::Ready(_)) => {
                                session.stale = Some(copy::unread(&failure));
                            }
                            Err(failure) => {
                                session.load = Load::Failed {
                                    reason: copy::unread(&failure),
                                    unreachable: matches!(failure, ProFailure::Unreachable),
                                };
                            }
                        }
                    }
                }
                cx.notify();
                cx.refresh_windows();
            });
        })
        .detach();
        cx.notify();
    }

    /// Shows a plan read here or handed back by a finished sign-in. Pro on
    /// with an action held and no sign-in running leaves it one click away.
    fn show(&mut self, status: Status, cx: &mut Context<Self>) {
        self.stale = None;
        let pro = status.is_pro();
        self.moved(status, cx);
        if pro && self.pending.is_some() && matches!(self.step, Step::Idle) {
            self.step = Step::Ready;
        }
        cx.refresh_windows();
    }

    /// Takes a new plan, and notes for the banner how it moved: Pro kept
    /// or back says so for a few seconds; Pro ended while the app ran says
    /// so once.
    fn moved(&mut self, status: Status, cx: &mut Context<Self>) {
        let before = self
            .status()
            .map(|before| (phase(before), before.lapsed.clone()));
        let after = phase(&status);
        let moved_phase = before.as_ref().is_some_and(|(phase, _)| *phase != after);
        let flash = match (before, after) {
            (Some((Phase::Ending, _)), Phase::On) => Some(Flash::Kept(status.expires_at.clone())),
            (Some((Phase::Ended, lapsed)), Phase::On | Phase::Ending) => {
                Some(Flash::Back(lapsed.map(|l| l.locked_profiles)))
            }
            (Some((Phase::On | Phase::Ending, _)), Phase::Ended) => {
                self.ended_here = true;
                None
            }
            _ => None,
        };
        if after != Phase::Ended {
            self.ended_here = false;
        }
        // A banner closed in one phase comes back when the plan returns to it.
        if moved_phase {
            self.dismissed = None;
        }
        self.load = Load::Ready(status);
        if let Some(flash) = flash {
            self.flash = Some(flash);
            self.flash_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FLASH).await;
                let _ = this.update(cx, |session, cx| {
                    session.flash = None;
                    cx.notify();
                    cx.refresh_windows();
                });
            }));
        }
    }

    /// Closes the banner as it stands now.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.flash = None;
        self.dismissed = self.status().map(|s| (phase(s), s.days_left));
        cx.notify();
        cx.refresh_windows();
    }

    /// Starts the browser sign-in, then asks Agent Interface Core once a second
    /// how it stands. Every Pro action label starts this same sign-in.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.signing_in() {
            return;
        }
        let Some(client) = self.client.clone() else {
            self.refresh(cx);
            return;
        };
        // Starting counts as signing in, which holds off other commands; it
        // is not busy, so a cancelled start leaves the next one free to go.
        self.step = Step::Starting;
        self.note = None;
        let reply = Reply::asked();
        self.asked = Some(reply.clone());
        let work = cx.background_executor().spawn({
            let (client, reply) = (client.clone(), reply.clone());
            async move {
                let result = client.pro(&["login", "start", "--json"], None, &|| true);
                let started = result
                    .as_ref()
                    .ok()
                    .and_then(|body| LoginStart::parse(body));
                reply.answered(started.map(|start| cancel_login(client, start.login_id)));
                result
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |session, cx| {
                // Cancelled while it started: the browser stays closed, and
                // the login was let go as its answer came.
                if reply.take() {
                    session.started(client, result, cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn started(
        &mut self,
        client: Client,
        result: Result<Vec<u8>, ProFailure>,
        cx: &mut Context<Self>,
    ) {
        let start = match result {
            Ok(body) => LoginStart::parse(&body)
                .ok_or_else(|| copy::unavailable(&ProFailure::Failed(Error::CommandFailed))),
            Err(failure) => Err(copy::unavailable(&failure)),
        };
        let start = match start {
            Ok(start) => start,
            Err(reason) => {
                self.step = Step::Failed(reason);
                self.refresh(cx);
                return;
            }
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
                    .update(cx, |session, cx| session.polled(result, cx))
                    .unwrap_or(true)
                {
                    break;
                }
            }
        });
        self.step = Step::Waiting(Login {
            id: start.login_id,
            url: start.authorize_url,
            client,
            executor: cx.background_executor().clone(),
            armed: true,
            pasting: false,
            verifying: false,
            refused: None,
            _poll: poll,
        });
    }

    /// Takes one poll's answer; whether the sign-in has ended.
    fn polled(&mut self, result: Result<Vec<u8>, ProFailure>, cx: &mut Context<Self>) -> bool {
        let Step::Waiting(login) = &mut self.step else {
            return true;
        };
        // A poll that can't be read, or fails without a refusal, is tried
        // again: the person may still be signing in on the website.
        let answer = match result {
            Ok(body) => match LoginStatus::parse(&body) {
                Some(answer) => Ok(answer),
                None => return false,
            },
            Err(ProFailure::Refused(refusal)) => Err(refusal),
            Err(_) => return false,
        };
        let reason: SharedString = match answer {
            Ok(LoginStatus {
                state: LoginState::Pending | LoginState::Unknown,
                ..
            }) => return false,
            Ok(LoginStatus {
                state: LoginState::Completed,
                status,
                ..
            }) => {
                self.signed_in(status, cx);
                return true;
            }
            Ok(LoginStatus {
                error: Some(error), ..
            })
            | Err(error) => copy::refused(&error).into(),
            Ok(LoginStatus {
                state: LoginState::Cancelled,
                ..
            }) => "The sign-in was cancelled in the browser.".into(),
            Ok(LoginStatus {
                state: LoginState::Expired,
                ..
            }) => "The browser sign-in timed out.".into(),
            Ok(_) => copy::unavailable(&ProFailure::Failed(Error::CommandFailed)),
        };
        // Ended: nothing is left to cancel.
        login.armed = false;
        self.step = Step::Failed(reason);
        cx.notify();
        true
    }

    /// Signed in: shows the new plan and, with Pro on, says to the surface
    /// holding an action that it may run. Unclaimed, it waits one click away.
    fn signed_in(&mut self, status: Option<Status>, cx: &mut Context<Self>) {
        if let Step::Waiting(login) = &mut self.step {
            login.armed = false;
        }
        self.step = Step::Idle;
        match status {
            Some(status) => {
                // A read started earlier may still say Free.
                self.reads += 1;
                let pro = status.is_pro();
                self.stale = None;
                self.moved(status, cx);
                cx.refresh_windows();
                if pro && let Some(pending) = &self.pending {
                    self.step = Step::Ready;
                    cx.emit(Resume(pending.key.clone()));
                }
            }
            None => self.refresh(cx),
        }
        cx.notify();
    }

    /// Shows the field for the one-time code the website offers when the
    /// browser can't hand the sign-in back.
    pub fn paste(&mut self, pasting: bool, cx: &mut Context<Self>) {
        if let Step::Waiting(login) = &mut self.step {
            login.pasting = pasting;
            login.refused = None;
            cx.notify();
        }
    }

    /// Cancels the sign-in, also while it starts, or lets a failed one go.
    /// The held action stays
    /// with its surface. It may have completed in the browser a moment ago,
    /// so the plan is read again.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let was = std::mem::replace(&mut self.step, Step::Idle);
        if let Some(reply) = self.asked.take() {
            reply.give_up();
        }
        if matches!(was, Step::Waiting(_)) {
            self.refresh(cx);
        }
        cx.notify();
    }

    /// Finishes signing in with the one-time code in `field`, passed to
    /// Agent Interface Core on its stdin.
    pub fn complete(&mut self, field: &Entity<NameField>, cx: &mut Context<Self>) {
        let Step::Waiting(login) = &mut self.step else {
            return;
        };
        if self.busy || field.read(cx).composing() {
            return;
        }
        let code = field.read(cx).value().trim().to_owned();
        if code.is_empty() {
            return;
        }
        let (client, id) = (login.client.clone(), login.id.clone());
        login.verifying = true;
        login.refused = None;
        self.busy = true;
        let field = field.clone();
        let work = cx.background_executor().spawn(async move {
            let arguments = ["login", "complete", "--json", &id, "--code-stdin"];
            client.pro(&arguments, Some(code.as_bytes()), &|| true)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |session, cx| {
                session.busy = false;
                // A refused code stays, to be corrected rather than copied again.
                if result.is_ok() {
                    field.update(cx, |field, cx| field.clear(cx));
                }
                match result {
                    // The poll may have completed this sign-in meanwhile;
                    // one it saw fail, the code finished after all.
                    Ok(body) if matches!(session.step, Step::Waiting(_) | Step::Failed(_)) => {
                        session.signed_in(Status::parse(&body), cx)
                    }
                    Ok(_) => {}
                    Err(failure) => {
                        if let Step::Waiting(login) = &mut session.step {
                            login.verifying = false;
                            login.refused = Some(match &failure {
                                ProFailure::Refused(Refusal {
                                    code: Code::InvalidCode,
                                    ..
                                }) => "That code didn't match. Check it and try again.".into(),
                                failure => copy::unavailable(failure),
                            });
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Forgets the account on this machine, which goes back to Free.
    pub fn forget(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self
            .client
            .clone()
            .filter(|_| !self.busy && !self.signing_in())
        else {
            return;
        };
        self.busy = true;
        self.note = None;
        let work = cx
            .background_executor()
            .spawn(async move { client.pro(&["forget", "--json"], None, &|| true) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |session, cx| {
                session.busy = false;
                session.note = Some(match result {
                    // Its plan is gone: show none until the next read says.
                    Ok(_) => {
                        session.load = Load::Loading;
                        "The account was forgotten on this machine.".into()
                    }
                    Err(failure) => copy::unavailable(&failure),
                });
                session.refresh(cx);
            });
        })
        .detach();
        cx.notify();
    }
}

/// Where the plan stands, as the card and Settings › Pro draw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Free,
    /// Free, and Agent Interface Core says sign-up isn't open yet.
    Closed,
    /// Pro, in its last days.
    Ending,
    /// Pro, ended.
    Ended,
    /// Pro, a trial or the owner's licence, in force.
    On,
}

/// Where `status` stands.
pub(super) fn phase(status: &Status) -> Phase {
    match (status.plan, status.standing) {
        (Plan::ProTrial | Plan::Pro | Plan::Owner, Standing::Expired) => Phase::Ended,
        _ if status.is_expiring() => Phase::Ending,
        _ if status.is_pro() => Phase::On,
        // An account whose Pro ended reads back as Free with what lapsed.
        _ if status.lapsed.is_some() => Phase::Ended,
        _ if status.signup_closed() => Phase::Closed,
        _ => Phase::Free,
    }
}

/// The button beside Pro that is on or has ended; `None` where there is
/// nothing to press. Pro that is on is offered to keep only while it can be
/// bought; after its end a sign-in stays, for an account that has Pro again.
pub(super) fn renew_label(status: &Status) -> Option<&'static str> {
    let sold = status.billing_open == Some(true);
    match (phase(status), status.plan) {
        (Phase::Ended, _) => Some(if sold { "Renew Pro" } else { "Sign in" }),
        (Phase::Ending, _) | (Phase::On, Plan::ProTrial) => sold.then_some("Keep Pro"),
        _ => None,
    }
}

/// The one label that starts Pro, as Agent Interface Core's status and offer say.
pub(super) fn start_label(status: Option<&Status>) -> &'static str {
    let Some(status) = status else {
        return "Start free trial";
    };
    match renew_label(status) {
        Some(label) => label,
        None if status
            .offer
            .as_ref()
            .is_some_and(|o| o.kind == OfferKind::Founding) =>
        {
            "Claim your free month"
        }
        _ => "Start free trial",
    }
}
