//! Machines asking to join a profile: one list per verified profile
//! connection, read again whenever the push stream says a request opened or
//! closed, and the approval or denial of each. Waiting on You draws them
//! with [`card`]; the navigation panel only marks the slot of a workspace
//! whose profile has one waiting.
use super::{
    components as ui,
    design::{colors, tokens},
};
use agent_interface_roster::profiles::{
    AddError, Connection, Error,
    join_requests::{Closed, Outcome, Request},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{App, Context, Div, Entity, SharedString, Task, Window, div, prelude::*, px};
use std::{collections::HashMap, time::Duration};

/// Quarter seconds between attempts to open the stream, and the most they
/// grow to while the service refuses it.
const RETRY: u32 = 12;
const RETRY_REFUSED_MAX: u32 = 240;
/// How long a failed read waits before it is tried again.
const READ_AGAIN: Duration = Duration::from_secs(5);
/// How long what came of a request stays shown.
const SHOWN: Duration = Duration::from_secs(12);
/// How many times an answer whose reply was lost, for a request no longer
/// listed, is sent again to learn its outcome.
const REPLAYS: u32 = 5;
/// How many machine names are kept for closures still to come.
const NAMES: usize = 64;
const NOT_ANSWERING: &str = "Agent Interface Core isn\u{2019}t answering. Try again.";
/// Core refused this caller the list.
const REFUSED: &str = "Agent Interface Core doesn\u{2019}t let this app read join requests.";

/// An answer on its way, under the request ID a repeat reuses.
struct Answering {
    approve: bool,
    key: String,
    machine: String,
    /// Whether it is being sent now.
    sending: bool,
    /// Whether its last reply was lost, so its outcome is unknown.
    lost: bool,
    /// How many times it was sent again for a request no longer listed.
    replays: u32,
}

pub(super) struct Requests {
    /// The machines waiting for the owner, as the service lists them.
    pub waiting: Vec<Request>,
    /// Why the last answer to a waiting request failed, by request ID.
    pub notes: HashMap<String, String>,
    /// What came of a request that closed lately.
    pub closed: Option<String>,
    /// Why the requests can't be read at all.
    pub refused: Option<&'static str>,
    /// Whether the last read worked; none before the first.
    pub current: Option<bool>,
    answering: HashMap<String, Answering>,
    /// The machine each request seen came from, to word its closure.
    names: HashMap<String, String>,
    /// Counts the closures heard: a read started before the last one may
    /// still list its request, so it is read again instead.
    closures: u64,
    service: Connection,
    alive: agent_interface_roster::StreamCancel,
    reading: Option<Task<()>>,
    dirty: bool,
    _events: Task<()>,
    _clear: Option<Task<()>>,
    _read_again: Option<Task<()>>,
    _replay: Option<Task<()>>,
}

impl Drop for Requests {
    fn drop(&mut self) {
        self.alive.stop();
    }
}

impl Requests {
    pub fn shared(connection: &Connection, cx: &mut App) -> Entity<Self> {
        super::connections::shared_entity(
            connection.connection_key(),
            |cx| Self::new(connection.clone(), cx),
            cx,
        )
    }

    fn new(service: Connection, cx: &mut Context<Self>) -> Self {
        let alive = agent_interface_roster::StreamCancel::new();
        let running = alive.clone();
        let c = service.clone();
        // Unbounded, so no closure is dropped while the window is busy.
        let (tx, mut rx) = mpsc::unbounded::<Option<Closed>>();
        let _ = std::thread::Builder::new()
            .name("join-requests".into())
            .spawn(move || {
                let mut wait = RETRY;
                while running.is_live() {
                    let mut opened = false;
                    let watched = c.watch_join_requests_with_cancel(&running, &mut |closed| {
                        opened = true;
                        let _ = tx.unbounded_send(closed);
                    });
                    if !running.is_live() || watched == Err(Error::Unsupported) {
                        // A service without join requests has none to show.
                        let _ = tx.unbounded_send(None);
                        break;
                    }
                    let refused = watched.is_err_and(|e| e != Error::Unavailable);
                    if !refused || opened {
                        wait = RETRY;
                    }
                    // The list is read again once the stream opens again.
                    let _ = tx.unbounded_send(None);
                    if !super::connections::sleep_backoff(
                        &running,
                        &mut wait,
                        refused,
                        RETRY_REFUSED_MAX,
                    ) {
                        return;
                    }
                }
            });
        let events = cx.spawn(async move |this, cx| {
            while let Some(closed) = rx.next().await {
                let applied = this.update(cx, |requests, cx| match closed {
                    Some(closed) => requests.closure(closed, cx),
                    None => requests.refresh(cx),
                });
                if applied.is_err() {
                    break;
                }
            }
        });
        Self {
            waiting: Vec::new(),
            notes: HashMap::new(),
            closed: None,
            refused: None,
            current: None,
            answering: HashMap::new(),
            names: HashMap::new(),
            closures: 0,
            service,
            alive,
            reading: None,
            dirty: false,
            _events: events,
            _clear: None,
            _read_again: None,
            _replay: None,
        }
    }

    /// Read the waiting requests again. A read that fails for a while keeps
    /// the requests shown and is tried again shortly.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.reading.is_some() {
            self.dirty = true;
            return;
        }
        self._read_again = None;
        let c = self.service.clone();
        let started = self.closures;
        let read = super::profile_reads::owned(cx, &self.service, move || c.join_requests());
        self.reading = Some(cx.spawn(async move |this, cx| {
            let result = read.await.unwrap_or(Err(Error::Unavailable));
            let _ = this.update(cx, |requests, cx| {
                requests.reading = None;
                if requests.closures != started {
                    // It may list a request that closed since it started.
                    requests.dirty = true;
                } else {
                    requests.read(result, cx);
                }
                if std::mem::take(&mut requests.dirty) {
                    requests.refresh(cx);
                }
            });
        }));
    }

    fn read(&mut self, result: Result<Vec<Request>, Error>, cx: &mut Context<Self>) {
        let current = matches!(
            result,
            Ok(_) | Err(Error::Unsupported | Error::Refused(403))
        );
        if self.current.replace(current) != Some(current) {
            cx.notify();
        }
        let waiting = match result {
            Ok(waiting) => waiting,
            Err(Error::Unsupported) => Vec::new(),
            Err(Error::Refused(403)) => {
                if self.refused.is_none() || !self.waiting.is_empty() {
                    self.waiting.clear();
                    self.notes.clear();
                    self.refused = Some(REFUSED);
                    cx.notify();
                }
                return;
            }
            Err(_) => {
                self._read_again = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(READ_AGAIN).await;
                    let _ = this.update(cx, |requests, cx| requests.refresh(cx));
                }));
                return;
            }
        };
        let cleared = self.refused.take().is_some();
        let listed = |id: &str| waiting.iter().any(|r| r.id == id);
        self.notes.retain(|id, _| listed(id));
        let replays = replays(&self.answering, &listed);
        self.answering
            .retain(|id, a| a.sending || a.lost || listed(id));
        // A request just gone may still close, as its frame says, so names
        // are kept until there are many.
        if self.names.len() > NAMES {
            self.names
                .retain(|id, _| listed(id) || self.answering.contains_key(id));
        }
        for request in &waiting {
            self.names
                .insert(request.id.clone(), request.machine_name.clone());
        }
        if cleared || self.waiting != waiting {
            self.waiting = waiting;
            cx.notify();
        }
        for id in replays {
            self.replay(&id, cx);
        }
    }

    /// A request closed, as the stream or the reply to an answer says.
    fn closure(&mut self, closed: Closed, cx: &mut Context<Self>) {
        // Every closure discards a read already under way, which may list
        // the request still, even one this app has no name for yet.
        self.closures += 1;
        self.waiting.retain(|r| r.id != closed.id);
        self.notes.remove(&closed.id);
        let answered = self.answering.remove(&closed.id).map(|a| a.machine);
        let known = self.names.remove(&closed.id);
        // Worded once, for a request seen here: the answer's reply and the
        // stream both tell it.
        if let Some(machine) = answered.or(known) {
            self.show_closed(outcome(&machine, closed.outcome), cx);
        }
        cx.notify();
        self.refresh(cx);
    }

    /// Send a lost answer for a request no longer listed again, a few times
    /// at most, to learn its outcome.
    fn replay(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(answering) = self.answering.get_mut(id) else {
            return;
        };
        if answering.sending {
            return;
        }
        if answering.replays >= REPLAYS {
            let machine = answering.machine.clone();
            self.answering.remove(id);
            self.names.remove(id);
            self.show_closed(
                format!("{machine}: Agent Interface Core didn\u{2019}t say how the answer went."),
                cx,
            );
            cx.notify();
            return;
        }
        answering.replays += 1;
        self.send(id, cx);
    }

    /// Whether an answer to `id` is being sent.
    pub fn sending(&self, id: &str) -> bool {
        self.answering.get(id).is_some_and(|a| a.sending)
    }

    /// Approve or deny request `id`, if Core lets this app answer it.
    /// An answer whose reply was lost is sent again under the same request
    /// ID, so it is never applied twice.
    pub fn answer(&mut self, id: &str, approve: bool, cx: &mut Context<Self>) {
        let Some(request) = self.waiting.iter().find(|r| r.id == id && r.can_approve) else {
            return;
        };
        let machine = request.machine_name.clone();
        let answering = self
            .answering
            .entry(id.to_owned())
            .or_insert_with(|| Answering {
                approve,
                key: new_key(),
                machine,
                sending: false,
                lost: false,
                replays: 0,
            });
        if answering.sending {
            return;
        }
        // The other answer is another request.
        if answering.approve != approve {
            answering.approve = approve;
            answering.key = new_key();
        }
        self.send(id, cx);
    }

    /// Send the answer to `id` as it stands.
    fn send(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(answering) = self.answering.get_mut(id) else {
            return;
        };
        answering.sending = true;
        let (approve, key) = (answering.approve, answering.key.clone());
        self.notes.remove(id);
        cx.notify();
        let c = self.service.clone();
        let request = id.to_owned();
        let sent = cx
            .background_executor()
            .spawn(async move { c.answer_join_request(&request, approve, &key) });
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            let result = sent.await;
            let _ = this.update(cx, |requests, cx| requests.sent(id, result, cx));
        })
        .detach();
    }

    fn sent(&mut self, id: String, result: Result<Closed, AddError>, cx: &mut Context<Self>) {
        let error = match result {
            Ok(closed) => return self.closure(closed, cx),
            Err(error) => error,
        };
        // A home that moves says nothing of an earlier try whose reply was lost.
        let before = self.answering.get(&id).is_some_and(|a| a.lost);
        let lost = lost(&error) || (before && home_refusal(&error).is_some());
        let machine = match self.answering.get_mut(&id) {
            // Its outcome is unknown: the next attempt repeats it.
            Some(answering) if lost => {
                answering.sending = false;
                answering.lost = true;
                answering.machine.clone()
            }
            _ => match self.answering.remove(&id) {
                Some(answering) => answering.machine,
                None => return,
            },
        };
        if self.waiting.iter().any(|r| r.id == id) {
            let repeated = match &error {
                AddError::Connection(error) if before => error.home_repeated(),
                _ => None,
            };
            let said = repeated.map_or_else(|| failure(error), str::to_owned);
            self.notes.insert(id, said);
        } else if lost {
            // No button is left to press: try again by itself shortly, with
            // every other such answer.
            if self._replay.is_none() {
                self._replay = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(READ_AGAIN).await;
                    let _ = this.update(cx, |requests, cx| {
                        requests._replay = None;
                        let listed = |id: &str| requests.waiting.iter().any(|r| r.id == id);
                        for id in replays(&requests.answering, &listed) {
                            requests.replay(&id, cx);
                        }
                    });
                }));
            }
        } else {
            self.names.remove(&id);
            self.show_closed(format!("{machine}: {}", failure(error)), cx);
        }
        cx.notify();
    }

    fn show_closed(&mut self, text: String, cx: &mut Context<Self>) {
        self.closed = Some(text);
        self._clear = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOWN).await;
            let _ = this.update(cx, |requests, cx| {
                requests.closed = None;
                cx.notify();
            });
        }));
    }
}

/// The lost answers, for requests no longer listed, to send again.
fn replays(answering: &HashMap<String, Answering>, listed: &dyn Fn(&str) -> bool) -> Vec<String> {
    answering
        .iter()
        .filter(|(id, a)| a.lost && !a.sending && !listed(id))
        .map(|(id, _)| id.clone())
        .collect()
}

fn new_key() -> String {
    uuid::Uuid::now_v7().simple().to_string()
}

/// Whether the reply was lost, so the answer's outcome is unknown.
pub(super) fn lost(error: &AddError) -> bool {
    matches!(
        error,
        AddError::Connection(Error::Unavailable | Error::Refused(500..=599))
    )
}

/// What to say when the profile's home moves or has moved: nothing was taken
/// this time.
pub(super) fn home_refusal(error: &AddError) -> Option<&'static str> {
    match error {
        AddError::Connection(error) => error.home_refusal(),
        _ => None,
    }
}

/// What the person reads once a request closed.
fn outcome(machine: &str, outcome: Outcome) -> String {
    match outcome {
        Outcome::Approved => format!("{machine} joined the profile."),
        Outcome::Denied => format!("{machine} was not let in."),
        Outcome::Failed => format!("{machine} couldn\u{2019}t join. It must ask again."),
        Outcome::Expired => format!("{machine}\u{2019}s request lapsed. It must ask again."),
        Outcome::Cancelled => format!("{machine} gave up its request."),
        Outcome::Closed => format!("{machine}\u{2019}s request closed."),
    }
}

/// What the person reads when an answer was not taken.
fn failure(error: AddError) -> String {
    match error {
        AddError::Refused(reason) => reason,
        AddError::NeedsPro(feature) => feature.needs_pro().into(),
        error if lost(&error) => NOT_ANSWERING.into(),
        AddError::Connection(Error::Refused(status)) => {
            format!("Agent Interface Core refused the answer (status {status}).")
        }
        AddError::Connection(error) => error
            .home_refusal()
            .unwrap_or("The answer or its reply wasn\u{2019}t valid.")
            .into(),
    }
}

/// A machine's request to join: who asks, until when, the fingerprint to
/// compare, the agent that started it, why the last answer failed, and
/// Approve and Deny when Core lets this app answer it.
pub(super) fn card(entity: &Entity<Requests>, request: &Request, cx: &App) -> Div {
    let (t, c) = (tokens(), colors());
    let requests = entity.read(cx);
    let sending = requests.sending(&request.id);
    let answer = |approve: bool| {
        let (entity, id) = (entity.clone(), request.id.clone());
        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            entity.update(cx, |requests, cx| requests.answer(&id, approve, cx));
        }
    };
    let (heading, until, fingerprint) = card_summary(request);
    let meta = |text: String| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
    let answers = if request.can_approve {
        div()
            .flex()
            .flex_wrap()
            .gap(px(t.space.s8))
            .child(
                ui::button_if(
                    !sending,
                    SharedString::from(format!("join-deny-{}", request.id)),
                    "Deny",
                    ui::Button::Secondary,
                )
                .when(!sending, |el| el.on_click(answer(false))),
            )
            .child(
                ui::button_if(
                    !sending,
                    SharedString::from(format!("join-approve-{}", request.id)),
                    "Approve",
                    ui::Button::Primary,
                )
                .when(!sending, |el| el.on_click(answer(true))),
            )
    } else {
        meta("Only an approver with the Machines capability can answer it.".into())
    };
    ui::info_card()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(t.space.s8))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_color(c.text)
                        .child(heading),
                )
                .child(
                    ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta).child(until),
                ),
        )
        .child(ui::mono(fingerprint))
        .child(meta(
            "Approve only if the joining machine shows this fingerprint.".into(),
        ))
        .children(
            request
                .initiated_by
                .as_ref()
                .map(|agent| meta(format!("Started by {agent}."))),
        )
        .children(requests.notes.get(&request.id).map(|note| {
            ui::text(div().text_color(c.attention_text), &t.text.meta).child(note.clone())
        }))
        .child(answers)
}

/// The heading, expiry label, and SHA256 fingerprint shown on a join request card.
pub(super) fn card_summary(request: &Request) -> (String, String, String) {
    let heading = format!("{} wants to join", request.machine_name);
    let until = lapses(&request.expires_at)
        .map(|at| format!("until {at}"))
        .unwrap_or_default();
    (heading, until, request.fingerprint.clone())
}

/// When a request lapses, on this machine's clock.
pub(super) fn lapses(expires_at: &str) -> Option<String> {
    let at = chrono::DateTime::parse_from_rfc3339(expires_at).ok()?;
    Some(at.with_timezone(&chrono::Local).format("%H:%M").to_string())
}

#[cfg(test)]
mod tests;
