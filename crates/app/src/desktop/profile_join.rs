//! Settings › Profiles › Join a profile: this machine joins a profile another
//! machine is home to. It lists the profiles open for joining on the local
//! network; once one is chosen, both machines show the same six-digit number,
//! the person here confirms it, and the owner approves on a machine of the
//! profile.
use super::{
    components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField},
    profile_management::Back,
};
use crate::profiles::{Client, join::Join};
use agent_interface_roster::{
    joining::{self, Machine, Step},
    profiles::setup::join::{Action, Announced, Event, Outcome, Pending, Request, Start},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, EventEmitter, FocusHandle, SharedString, Window, div, prelude::*, px};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

/// Closed pages' cancellations whose first attempt hasn't finished.
static GIVING_UP: AtomicUsize = AtomicUsize::new(0);

/// Wait, at most `limit`, for closed pages' cancellations to make their
/// first attempt, so quitting doesn't cut them off before they start.
pub(super) fn settle_cancellations(limit: Duration) {
    let deadline = Instant::now() + limit;
    while GIVING_UP.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How often a join is asked again when this machine's service can't be
/// found to follow it.
const ASK_AGAIN: Duration = Duration::from_secs(5);
/// The longest wait before following the service's push stream again.
const RECONNECT: Duration = Duration::from_secs(30);
/// How many times a page that closed tries to give its join up.
const ABANDON_TRIES: u32 = 6;

enum Stage {
    /// Looking for profiles open for joining.
    Looking,
    Found(Vec<Announced>),
    LookFailed(SharedString),
    /// The join has no number yet; `name` is the profile's.
    Joining {
        name: SharedString,
    },
    /// The number to compare and confirm here.
    Confirm(Pending),
    /// Confirmed; the owner compares the number and answers.
    Waiting(Pending),
    /// The join ended, or can't go on.
    Ended {
        title: SharedString,
        note: SharedString,
        joined: bool,
    },
}

/// What a worker reports.
enum Update {
    Looked(Result<Vec<Announced>, SharedString>),
    Ran(Result<Box<Event>, SharedString>),
    Confirmed(Result<(), joining::Error>),
    /// The join changed on this machine's service to this step and
    /// exchange, or, from a timer, may have changed.
    Changed(Option<(Step, Option<String>)>),
}

pub(super) struct Pane {
    client: Client,
    stage: Stage,
    join: Option<Arc<Join>>,
    /// A note under the current stage, such as a refused confirmation.
    note: Option<SharedString>,
    /// A request or confirmation is running.
    busy: bool,
    /// Counts the searches and joins this page started; a worker's update
    /// for an earlier one changes nothing.
    generation: u64,
    /// The join changed while a request ran: ask again once it ends.
    changed: bool,
    /// The person gave the join up: every ask is the cancellation until it
    /// is answered.
    cancelling: bool,
    /// Leave once the cancellation is answered, as Back asked.
    leaving: bool,
    /// False once the join being followed ends or is left.
    following: Arc<AtomicBool>,
    /// False once the person gave the join up: a confirmation not yet sent
    /// is then not sent.
    confirmable: Arc<AtomicBool>,
    /// The one pending ask after a request that got no answer.
    retry: Option<gpui::Task<()>>,
    /// False once the page closes: workers stop.
    live: Arc<AtomicBool>,
    sender: mpsc::UnboundedSender<(u64, Update)>,
    /// Gives a join in progress up when the app quits.
    _quitting: gpui::Subscription,
    /// The field a join code is typed in, once asked for.
    code: Option<(gpui::Entity<NameField>, gpui::Subscription)>,
    pub focus: FocusHandle,
}

impl EventEmitter<Back> for Pane {}

impl Drop for Pane {
    /// A page closed with a join in progress, by another Settings tab or the
    /// window closing, gives it up, so nothing joins unseen.
    fn drop(&mut self) {
        self.give_up_in_background();
    }
}

impl Pane {
    pub fn new(client: Client, cx: &mut Context<Self>) -> Self {
        let (sender, mut receiver) = mpsc::unbounded::<(u64, Update)>();
        cx.spawn(async move |this, cx| {
            while let Some((generation, update)) = receiver.next().await {
                let applied = this.update(cx, |pane, cx| {
                    if generation == pane.generation {
                        pane.apply(update, cx);
                    }
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut pane = Self {
            client,
            stage: Stage::Looking,
            join: None,
            note: None,
            busy: false,
            generation: 0,
            changed: false,
            cancelling: false,
            leaving: false,
            following: Arc::new(AtomicBool::new(false)),
            confirmable: Arc::new(AtomicBool::new(true)),
            retry: None,
            live: Arc::new(AtomicBool::new(true)),
            sender,
            _quitting: cx.on_app_quit(|pane: &mut Self, _| {
                pane.give_up_in_background();
                settle_cancellations(Duration::from_secs(3));
                async {}
            }),
            code: None,
            focus: cx.focus_handle(),
        };
        pane.look(cx);
        pane
    }

    /// Stop this page's workers and give a join in progress up from a
    /// thread of its own, once.
    fn give_up_in_background(&mut self) {
        self.confirmable.store(false, Ordering::Release);
        self.following.store(false, Ordering::Release);
        self.live.store(false, Ordering::Release);
        if self.join_live()
            && let Some(join) = self.join.take()
        {
            GIVING_UP.fetch_add(1, Ordering::AcqRel);
            std::thread::spawn(move || abandon(&join));
        }
    }

    /// Whether a join was started and hasn't ended.
    fn join_live(&self) -> bool {
        self.join.is_some() && !matches!(self.stage, Stage::Ended { .. })
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        if self.join_live() {
            return;
        }
        self.generation += 1;
        self.retry = None;
        self.following.store(false, Ordering::Release);
        self.stage = Stage::Looking;
        self.join = None;
        self.note = None;
        (self.busy, self.changed, self.cancelling) = (false, false, false);
        let (client, live, sender) = (self.client.clone(), self.live.clone(), self.sender.clone());
        let generation = self.generation;
        cx.background_executor()
            .spawn(async move {
                let id = uuid::Uuid::now_v7().simple().to_string();
                let found = client
                    .discover(&id, &|| live.load(Ordering::Acquire))
                    .map_err(|_| SharedString::from("Couldn't look for profiles on this network."));
                let _ = sender.unbounded_send((generation, Update::Looked(found)));
            })
            .detach();
        cx.notify();
    }

    fn start(&mut self, profile: &Announced, cx: &mut Context<Self>) {
        // Only from the list on show, once.
        if !matches!(self.stage, Stage::Found(_)) || self.join.is_some() {
            return;
        }
        let id = uuid::Uuid::now_v7().simple().to_string();
        let start = Start::Number {
            profile_id: profile.profile_id.clone(),
            home: profile.home.clone(),
        };
        let Ok(request) = Request::join(&id, &start) else {
            self.note = Some("This profile can't be joined from here.".into());
            cx.notify();
            return;
        };
        self.begin(request, profile.profile_name.clone().into(), cx);
    }

    /// Start the join `request` to the profile called `name`.
    fn begin(&mut self, request: Request, name: SharedString, cx: &mut Context<Self>) {
        self.generation += 1;
        self.code = None;
        // A flag of its own, so a page that gave up an earlier join can
        // confirm this one, and that join's workers still see false.
        self.confirmable.store(false, Ordering::Release);
        self.confirmable = Arc::new(AtomicBool::new(true));
        self.join = Some(Arc::new(Join::new(&self.client, request)));
        self.stage = Stage::Joining { name };
        self.note = None;
        self.ask(cx);
        self.follow();
    }

    /// Show the field a join code is typed in.
    fn ask_for_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.code.is_some() || self.join_live() {
            return;
        }
        let field = cx.new(|cx| NameField::bare("", window, cx).with_limit(CODE_LIMIT));
        window.focus(&field.read(cx).focus.clone(), cx);
        let events = cx.subscribe(&field, |pane, _, event, cx| match event {
            NameEvent::Save => pane.start_code(cx),
            NameEvent::Cancel => {
                pane.code = None;
                pane.note = None;
                cx.notify();
            }
            NameEvent::Changed(_) => {
                if pane.note.take().is_some() {
                    cx.notify();
                }
            }
        });
        self.code = Some((field, events));
        cx.notify();
    }

    /// Join with the code typed: the code approves the join, so there is no
    /// number to compare.
    fn start_code(&mut self, cx: &mut Context<Self>) {
        if !code_allowed(&self.stage) || self.join_live() || self.busy {
            return;
        }
        let Some((field, _)) = &self.code else {
            return;
        };
        let code = field.read(cx).value().trim().to_owned();
        if code.is_empty() {
            return;
        }
        let id = uuid::Uuid::now_v7().simple().to_string();
        let Ok(request) = Request::join(&id, &Start::Code { code }) else {
            self.note = Some("That isn\u{2019}t a join code.".into());
            cx.notify();
            return;
        };
        self.code = None;
        self.begin(request, "the profile".into(), cx);
    }

    /// Send the join once, or its cancellation once the person gave it up;
    /// while a request runs, ask again when it ends.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let Some(join) = self.join.clone() else {
            return;
        };
        if self.busy {
            self.changed = true;
            return;
        }
        let action = if self.cancelling {
            Action::Cancel
        } else {
            Action::Join
        };
        self.busy = true;
        self.changed = false;
        self.retry = None;
        let (live, sender, generation) = (self.live.clone(), self.sender.clone(), self.generation);
        cx.background_executor()
            .spawn(async move {
                let ran = join
                    .run(action, &|| live.load(Ordering::Acquire), &mut |_| {})
                    .map(Box::new)
                    .map_err(|_| {
                        SharedString::from("Couldn't reach Agent Backbone on this machine.")
                    });
                let _ = sender.unbounded_send((generation, Update::Ran(ran)));
            })
            .detach();
        cx.notify();
    }

    /// Follow the join on this machine's service on a thread of its own, so a
    /// step the owner takes shows at once. A broken stream is followed again
    /// after a growing wait, and asks once meanwhile; with no service to
    /// follow, the join is asked again on a timer.
    fn follow(&mut self) {
        let Some(join) = self.join.clone() else {
            return;
        };
        self.following.store(false, Ordering::Release);
        self.following = Arc::new(AtomicBool::new(true));
        let (live, mine, sender) = (
            self.live.clone(),
            self.following.clone(),
            self.sender.clone(),
        );
        let generation = self.generation;
        std::thread::spawn(move || {
            let following = || live.load(Ordering::Acquire) && mine.load(Ordering::Acquire);
            let changed = |seen: Option<(Step, Option<String>)>| {
                sender
                    .unbounded_send((generation, Update::Changed(seen)))
                    .is_ok()
            };
            let id = join.join_id().to_owned();
            let Some(machine) = join.machine() else {
                while wait(ASK_AGAIN, &following) && changed(None) {}
                return;
            };
            let mut last: Option<(Step, Option<String>)> = None;
            let mut backoff = Duration::from_secs(1);
            while following() {
                let mut heard = false;
                let _ = machine.watch(&following, &mut |progress| {
                    heard = true;
                    let seen = Some((progress.step.clone(), progress.exchange.clone()));
                    if progress.join_id == id && last != seen {
                        last = seen.clone();
                        changed(seen);
                    }
                });
                // A stream that worked waits the least before it is followed again.
                if heard {
                    backoff = Duration::from_secs(1);
                }
                // Ask once the stream broke, and again once it is followed
                // anew: a service that restarted may know the join no more,
                // and its stream then says nothing about it.
                if !following() || !changed(None) || !wait(backoff, &following) || !changed(None) {
                    break;
                }
                backoff = (backoff * 2).min(RECONNECT);
            }
        });
    }

    fn confirm(&mut self, pending: &Pending, cx: &mut Context<Self>) {
        if self.busy || self.cancelling {
            return;
        }
        let Some(machine) = self.join.as_ref().and_then(|join| join.machine()) else {
            self.note = Some("Couldn't find Agent Backbone on this machine.".into());
            cx.notify();
            return;
        };
        self.busy = true;
        self.note = None;
        let shown = pending.clone();
        let (sender, generation, confirmable) = (
            self.sender.clone(),
            self.generation,
            self.confirmable.clone(),
        );
        cx.background_executor()
            .spawn(async move {
                let confirmed = confirm(&machine, &shown, &|| confirmable.load(Ordering::Acquire));
                let _ = sender.unbounded_send((generation, Update::Confirmed(confirmed)));
            })
            .detach();
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.join_live() {
            return;
        }
        self.cancelling = true;
        self.confirmable.store(false, Ordering::Release);
        self.note = Some("Cancelling…".into());
        self.ask(cx);
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        // A join in progress is given up first; the page leaves once
        // Agent Backbone answers. Back again after a cancellation that got no
        // answer leaves anyway, and closing keeps trying in the background.
        if self.join_live() && !self.leaving {
            self.leaving = true;
            self.cancel(cx);
        } else {
            self.leave(cx);
        }
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        self.retry = None;
        self.confirmable.store(false, Ordering::Release);
        self.following.store(false, Ordering::Release);
        self.live.store(false, Ordering::Release);
        cx.emit(Back);
    }

    fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::Looked(found) => {
                if matches!(self.stage, Stage::Looking) {
                    self.stage = match found {
                        Ok(profiles) => Stage::Found(profiles),
                        Err(message) => Stage::LookFailed(message),
                    };
                }
            }
            Update::Ran(ran) => {
                self.busy = false;
                let answered = match ran {
                    Ok(event) => self.settle(*event),
                    Err(message) => {
                        self.note = Some(message);
                        false
                    }
                };
                // A join still in progress that got no answer is asked
                // again shortly, as a step the stream already showed won't
                // show again.
                if !answered && self.join_live() && !self.changed {
                    self.retry_soon(cx);
                }
                if !self.join_live() {
                    self.retry = None;
                    self.following.store(false, Ordering::Release);
                    self.changed = false;
                    // Back leaves once the join is given up, but stays to
                    // show a join that completed first.
                    if self.leaving && !matches!(self.stage, Stage::Ended { joined: true, .. }) {
                        self.leave(cx);
                        return;
                    }
                    self.leaving = false;
                } else if self.changed {
                    self.ask(cx);
                }
            }
            Update::Confirmed(confirmed) => {
                self.busy = false;
                match confirmed {
                    // The person gave the join up meanwhile: the
                    // cancellation goes on, whatever the confirmation said.
                    _ if self.cancelling => self.ask(cx),
                    // Ask the join where it stands now: waiting for the owner,
                    // or a new number when this one was replaced.
                    Ok(())
                    | Err(joining::Error::NotAwaitingConfirmation | joining::Error::UnknownJoin) => {
                        self.ask(cx)
                    }
                    Err(joining::Error::Forbidden) => {
                        self.note = Some(
                            "Agent Backbone takes this only from Agent Interface opened as usual, not from an agent's terminal."
                                .into(),
                        )
                    }
                    Err(_) => self.note = Some("Couldn't confirm. Try again.".into()),
                }
                if self.busy {
                    // `ask` is running.
                } else if self.changed {
                    self.ask(cx);
                }
            }
            Update::Changed(seen) => {
                // A step the page already shows needs no new ask.
                let shown = match (&self.stage, &seen) {
                    (Stage::Confirm(pending), Some((Step::AwaitingConfirmation, exchange)))
                    | (Stage::Waiting(pending), Some((Step::WaitingForApproval, exchange))) => {
                        exchange.as_deref() == Some(pending.exchange.as_str())
                    }
                    _ => false,
                };
                if self.join_live() && !(shown && !self.cancelling) {
                    self.ask(cx);
                }
            }
        }
        cx.notify();
    }

    /// Ask again after a pause: one pending ask at most, dropped when the
    /// page asks, looks again, leaves or the join ends.
    fn retry_soon(&mut self, cx: &mut Context<Self>) {
        self.retry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ASK_AGAIN).await;
            let _ = this.update(cx, |pane, cx| {
                pane.retry = None;
                if pane.join_live() {
                    pane.ask(cx);
                }
            });
        }));
    }

    /// Move to what a result says; false when it said nothing new.
    fn settle(&mut self, event: Event) -> bool {
        match after(event, &self.profile_name(), self.cancelling) {
            Ok(stage) => {
                if !matches!(stage, Stage::Ended { .. }) && self.cancelling {
                    // Still in progress: the cancellation is asked again.
                    self.changed = true;
                } else {
                    self.note = None;
                }
                self.stage = stage;
                true
            }
            Err(note) => {
                self.note = Some(note);
                false
            }
        }
    }

    fn profile_name(&self) -> String {
        match &self.stage {
            Stage::Joining { name } => name.to_string(),
            Stage::Confirm(pending) | Stage::Waiting(pending) => pending.profile_name.clone(),
            _ => "the profile".into(),
        }
    }
}

/// Confirm `shown` only while this machine's service still waits for that
/// very number of that exchange and profile, and while `confirmable`;
/// otherwise ask the join again.
fn confirm(
    machine: &Machine,
    shown: &Pending,
    confirmable: &dyn Fn() -> bool,
) -> Result<(), joining::Error> {
    let progress = machine.progress(&shown.join_id)?;
    if !confirmable() {
        return Err(joining::Error::NotAwaitingConfirmation);
    }
    if progress.step != Step::AwaitingConfirmation
        || progress.profile_id.as_deref() != Some(&shown.profile_id)
        || progress.number.as_deref() != Some(&shown.number)
        || progress.exchange.as_deref() != Some(&shown.exchange)
    {
        return Err(joining::Error::NotAwaitingConfirmation);
    }
    let id = uuid::Uuid::now_v7().simple().to_string();
    // Checked again the moment the request would go out, so Cancel, Back
    // or closing the page during the read sends nothing.
    machine
        .confirm_if(&shown.join_id, &shown.exchange, &id, confirmable)
        .map(|_| ())
}

/// Give `join` up for a page that closed: send the cancellation until it is
/// answered, a few times at most.
fn abandon(join: &Join) {
    for attempt in 0..ABANDON_TRIES {
        let first = attempt == 0;
        let answered = join
            .run(Action::Cancel, &|| true, &mut |_| {})
            .is_ok_and(|event| !matches!(event.outcome, Some(Outcome::Other) | None));
        if first {
            GIVING_UP.fetch_sub(1, Ordering::AcqRel);
        }
        if answered {
            return;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Wait `period` while `going`; false when it stopped.
fn wait(period: Duration, going: &dyn Fn() -> bool) -> bool {
    let step = Duration::from_millis(250);
    let mut waited = Duration::ZERO;
    while waited < period {
        if !going() {
            return false;
        }
        std::thread::sleep(step);
        waited += step;
    }
    going()
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let mut page = div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .child(
                div().flex().child(
                    ui::button("join-back", "Back", ui::Button::Secondary)
                        .on_click(cx.listener(|pane, _, _, cx| pane.back(cx))),
                ),
            );
        match &self.stage {
            Stage::Looking => {
                page = page
                    .child(ui::group_title(
                        "Join a profile",
                        "Add this machine to a profile another machine is home to.",
                    ))
                    .child(ui::group_note("Looking for profiles open for joining…"))
            }
            Stage::LookFailed(message) => {
                page = page.child(ui::group_note(message.clone())).child(
                    div().flex().child(
                        ui::button("join-look-again", "Look again", ui::Button::Secondary)
                            .on_click(cx.listener(|pane, _, _, cx| pane.look(cx))),
                    ),
                )
            }
            Stage::Found(profiles) => {
                page = page.child(ui::group_title(
                    "Join a profile",
                    "Profiles open for joining on this network. On a machine of the profile, open it for joining first.",
                ));
                if profiles.is_empty() {
                    page = page.child(ui::group_note("No profile is open for joining right now."));
                } else {
                    let mut card = ui::group_card();
                    for (index, profile) in profiles.iter().enumerate() {
                        let chosen = profile.clone();
                        card = card.child(
                            ui::group_row(
                                SharedString::from(format!("join-profile-{index}")),
                                index == 0,
                                Some(
                                    ui::profile_mark(&profile.profile_name, t.size.profile_mark)
                                        .into_any_element(),
                                ),
                                profile.profile_name.clone(),
                                div().text_color(c.muted).child("Join"),
                            )
                            .on_click(cx.listener(move |pane, _, _, cx| pane.start(&chosen, cx))),
                        );
                    }
                    page = page.child(card);
                }
                page = page.child(
                    div().flex().child(
                        ui::button("join-look-again", "Look again", ui::Button::Secondary)
                            .on_click(cx.listener(|pane, _, _, cx| pane.look(cx))),
                    ),
                );
            }
            Stage::Joining { name } => {
                page = page.child(ui::group_title(
                    format!("Joining {name}"),
                    "Asking its home.",
                ));
                if self.busy {
                    page = page.child(ui::group_note("Working…"));
                }
                page = page.child(
                    div()
                        .flex()
                        .gap(px(t.space.s8))
                        .when(!self.busy && !self.cancelling, |row| {
                            row.child(
                                ui::button("join-retry", "Try again", ui::Button::Secondary)
                                    .on_click(cx.listener(|pane, _, _, cx| pane.ask(cx))),
                            )
                        })
                        .child(
                            ui::button("join-cancel", "Cancel", ui::Button::Secondary)
                                .on_click(cx.listener(|pane, _, _, cx| pane.cancel(cx))),
                        ),
                );
            }
            Stage::Confirm(pending) => {
                let confirm = pending.clone();
                page = page
                    .child(ui::group_title(
                        format!("Joining {}", pending.profile_name),
                        format!(
                            "Check that a machine of {} shows this number for this machine, then confirm.",
                            pending.profile_name
                        ),
                    ))
                    .child(number(&pending.number))
                    .child(
                        div()
                            .flex()
                            .gap(px(t.space.s8))
                            .child(
                                ui::button("join-confirm", "The numbers match", ui::Button::Primary)
                                    .when(self.busy || self.cancelling, |button| {
                                        button.opacity(0.5)
                                    })
                                    .on_click(cx.listener(move |pane, _, _, cx| {
                                        pane.confirm(&confirm, cx)
                                    })),
                            )
                            .child(
                                ui::button("join-cancel", "Cancel", ui::Button::Secondary)
                                    .on_click(cx.listener(|pane, _, _, cx| pane.cancel(cx))),
                            ),
                    )
            }
            Stage::Waiting(pending) => {
                page = page
                    .child(ui::group_title(
                        format!("Joining {}", pending.profile_name),
                        format!(
                            "Waiting for the owner to approve on a machine of {}, where the same number shows.",
                            pending.profile_name
                        ),
                    ))
                    .child(number(&pending.number))
                    .child(
                        div().flex().child(
                            ui::button("join-cancel", "Cancel", ui::Button::Secondary)
                                .on_click(cx.listener(|pane, _, _, cx| pane.cancel(cx))),
                        ),
                    )
            }
            Stage::Ended {
                title,
                note,
                joined,
            } => {
                page = page.child(ui::group_title(title.clone(), note.clone()));
                if !joined {
                    page = page.child(
                        div().flex().child(
                            ui::button("join-again", "Start again", ui::Button::Secondary)
                                .on_click(cx.listener(|pane, _, _, cx| pane.look(cx))),
                        ),
                    );
                }
            }
        }
        if self.busy && matches!(self.stage, Stage::Confirm(_) | Stage::Waiting(_)) {
            page = page.child(ui::group_note("Working…"));
        }
        if code_allowed(&self.stage) {
            page = match &self.code {
                None => page.child(
                    div().flex().child(
                        ui::button("join-with-code", "Join with a code", ui::Button::Secondary)
                            .on_click(
                                cx.listener(|pane, _, window, cx| pane.ask_for_code(window, cx)),
                            ),
                    ),
                ),
                Some((field, _)) => page
                    .child(ui::group_note(
                        "Enter the join code from a machine of the profile: Settings › Profiles, the profile, Get a join code.",
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s8))
                            .child(
                                div().flex_1().min_w_0().child(
                                    ui::setup_field(field.read(cx).focus.is_focused(window))
                                        .child(field.clone()),
                                ),
                            )
                            .child(
                                ui::button("join-code-start", "Join", ui::Button::Primary)
                                    .on_click(cx.listener(|pane, _, _, cx| pane.start_code(cx))),
                            ),
                    ),
            };
        }
        if let Some(note) = &self.note {
            page = page.child(div().text_color(c.attention_text).child(note.clone()));
        }
        page
    }
}

/// The most the code field takes, well above the longest code `backbone
/// setup` takes, 256 characters, so a longer paste shows and is refused as
/// not a code rather than cut.
const CODE_LIMIT: usize = 1024;

/// Whether a join code may be entered: before any join starts.
fn code_allowed(stage: &Stage) -> bool {
    matches!(
        stage,
        Stage::Looking | Stage::Found(_) | Stage::LookFailed(_)
    )
}

/// The stage a result leads to, or, for a result that ends nothing, the
/// note to show while the stage stays: the same request is then sent again.
/// A result that can't be retried ends the join, unless it answers a
/// cancellation, which is asked again.
fn after(event: Event, name: &str, cancelling: bool) -> Result<Stage, SharedString> {
    let ended = |title: &str, note: String, joined: bool| {
        Ok(Stage::Ended {
            title: SharedString::from(title.to_owned()),
            note: note.into(),
            joined,
        })
    };
    match event.outcome {
        Some(Outcome::ConfirmNumber(pending)) => Ok(Stage::Confirm(pending)),
        Some(Outcome::AwaitApproval(pending)) => Ok(Stage::Waiting(pending)),
        Some(Outcome::Joined { served: true }) => ended(
            "Joined",
            format!("This machine is now a machine of {name}. Its agents can work here."),
            true,
        ),
        Some(Outcome::Joined { served: false }) => ended(
            "Joined",
            format!("This machine is now a machine of {name}."),
            true,
        ),
        Some(Outcome::Denied) => ended(
            "Not approved",
            format!("The owner of {name} said no."),
            false,
        ),
        Some(Outcome::Expired) => ended(
            "The request lapsed",
            "It lapsed before both machines finished. Start again to get a new number.".into(),
            false,
        ),
        Some(Outcome::Cancelled) => ended(
            "Join cancelled",
            "Nothing changed on this machine.".into(),
            false,
        ),
        Some(Outcome::ProRequired { feature }) => ended(
            "Needs Pro",
            if feature == "second_profile" {
                "This machine serves a profile already. Serving another one needs Agent Backbone Pro."
            } else {
                "Adding a machine to a profile needs Agent Backbone Pro on its home."
            }
            .into(),
            false,
        ),
        Some(Outcome::Failed { reason }) => ended(
            "Couldn't join",
            match reason.as_str() {
                "home_unreachable" => format!("The home of {name} couldn't be reached."),
                "refused" => format!("The home of {name} refused the request."),
                "code_used" => "That join code was used already. Get a new one.".into(),
                "code_expired" => "That join code lapsed. Get a new one.".into(),
                _ => "The join couldn't finish. Start again.".into(),
            },
            false,
        ),
        _ => {
            let message = event
                .message
                .unwrap_or_else(|| "Agent Backbone couldn't go on.".into());
            // Only a failure that rules out sending the request again ends
            // the join; one that says nothing yet keeps it going.
            let unsettled = matches!(
                event.code.as_deref(),
                Some("service_unavailable" | "outcome_unknown")
            );
            let final_failure = event.status == "failed"
                && matches!(event.retry.as_deref(), Some("none" | "new_request"))
                && !unsettled;
            if cancelling {
                Err(format!("Not cancelled yet: {message}").into())
            } else if final_failure {
                ended("Couldn't join", message, false)
            } else {
                Err(message.into())
            }
        }
    }
}

/// The six digits, in two groups of three, large enough to compare across
/// the room.
fn number(digits: &str) -> impl IntoElement {
    let (head, tail) = digits.split_at(digits.len().min(3));
    div()
        .text_size(px(32.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(format!("{head} {tail}"))
}

#[cfg(test)]
mod tests;
