//! Machines asking to join a profile: one list per verified profile
//! connection, read again whenever the push stream says a request opened or
//! closed, and the owner's approval or denial of each.
use agent_interface_roster::profiles::{
    AddError, Connection, ConnectionKey, Error,
    join_requests::{Outcome, Request},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{App, AppContext, Context, Entity, Global, Task, WeakEntity};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Quarter seconds between attempts to open the stream, and the most they
/// grow to while the service refuses it.
const RETRY: u32 = 12;
const RETRY_REFUSED_MAX: u32 = 240;
/// How long what came of an answer stays shown.
const SHOWN: Duration = Duration::from_secs(12);
const NOT_ANSWERING: &str = "Agent Backbone isn\u{2019}t answering. Try again.";

/// Sent whenever what is shown changes.
pub(super) struct Updated;
impl gpui::EventEmitter<Updated> for Requests {}

#[derive(Default)]
struct Sources(HashMap<ConnectionKey, WeakEntity<Requests>>);
impl Global for Sources {}

/// An answer on its way, under the request ID a repeat reuses.
struct Answering {
    approve: bool,
    key: String,
    /// Whether it is being sent now.
    sending: bool,
}

pub(super) struct Requests {
    /// The machines waiting for the owner, oldest first as the service lists them.
    pub waiting: Vec<Request>,
    /// What came of the last answer, or why it failed, by request ID.
    pub notes: HashMap<String, String>,
    /// What came of an answer to a request no longer waiting.
    pub closed: Option<String>,
    answering: HashMap<String, Answering>,
    service: Connection,
    alive: Arc<AtomicBool>,
    reading: bool,
    dirty: bool,
    _events: Task<()>,
    _clear: Option<Task<()>>,
}

impl Drop for Requests {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

impl Requests {
    pub fn shared(connection: &Connection, cx: &mut App) -> Entity<Self> {
        let key = connection.connection_key();
        if let Some(existing) = cx
            .try_global::<Sources>()
            .and_then(|s| s.0.get(&key))
            .and_then(|e| e.upgrade())
        {
            return existing;
        }
        let requests = cx.new(|cx| Self::new(connection.clone(), cx));
        if !cx.has_global::<Sources>() {
            cx.set_global(Sources::default());
        }
        let sources = cx.global_mut::<Sources>();
        sources.0.retain(|_, e| e.upgrade().is_some());
        sources.0.insert(key, requests.downgrade());
        requests
    }

    fn new(service: Connection, cx: &mut Context<Self>) -> Self {
        let alive = Arc::new(AtomicBool::new(true));
        let running = alive.clone();
        let c = service.clone();
        let (mut tx, mut rx) = mpsc::channel(1);
        let _ = std::thread::Builder::new()
            .name("join-requests".into())
            .spawn(move || {
                let live = || running.load(Ordering::Acquire);
                let mut wait = RETRY;
                while live() {
                    let mut opened = false;
                    let watched = c.watch_join_requests(&live, &mut || {
                        opened = true;
                        let _ = tx.try_send(());
                    });
                    if !live() || watched == Err(Error::Unsupported) {
                        // A service without join requests has none to show.
                        let _ = tx.try_send(());
                        break;
                    }
                    let refused = watched.is_err_and(|e| e != Error::Unavailable);
                    if !refused || opened {
                        wait = RETRY;
                    }
                    // The list is read again once the stream opens again.
                    let _ = tx.try_send(());
                    let quarters = wait;
                    if refused {
                        wait = (wait * 2).min(RETRY_REFUSED_MAX);
                    }
                    for _ in 0..quarters {
                        if !live() {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                }
            });
        let events = cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                if this
                    .update(cx, |requests, cx| requests.refresh(cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            waiting: Vec::new(),
            notes: HashMap::new(),
            closed: None,
            answering: HashMap::new(),
            service,
            alive,
            reading: false,
            dirty: false,
            _events: events,
            _clear: None,
        }
    }

    /// Read the waiting requests again. A failed read shows none: the
    /// Connections section already says when Backbone is out of reach.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            self.dirty = true;
            return;
        }
        self.reading = true;
        let c = self.service.clone();
        let read = cx
            .background_executor()
            .spawn(async move { c.join_requests() });
        cx.spawn(async move |this, cx| {
            let waiting = read.await.unwrap_or_default();
            let _ = this.update(cx, |requests, cx| {
                requests.reading = false;
                if requests.waiting != waiting {
                    // A request no longer waiting needs no answer of its own.
                    requests
                        .notes
                        .retain(|id, _| waiting.iter().any(|r| &r.id == id));
                    requests
                        .answering
                        .retain(|id, a| a.sending || waiting.iter().any(|r| &r.id == id));
                    requests.waiting = waiting;
                    cx.emit(Updated);
                    cx.notify();
                }
                if std::mem::take(&mut requests.dirty) {
                    requests.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// Whether an answer to `id` is being sent.
    pub fn sending(&self, id: &str) -> bool {
        self.answering.get(id).is_some_and(|a| a.sending)
    }

    /// Approve or deny request `id`. An answer whose reply was lost is sent
    /// again under the same request ID, so it is never applied twice.
    pub fn answer(&mut self, id: &str, approve: bool, cx: &mut Context<Self>) {
        let Some(machine) = self.waiting.iter().find(|r| r.id == id) else {
            return;
        };
        let machine = machine.machine_name.clone();
        let answering = self
            .answering
            .entry(id.to_owned())
            .or_insert_with(|| Answering {
                approve,
                key: new_key(),
                sending: false,
            });
        if answering.sending {
            return;
        }
        // The other answer is another request.
        if answering.approve != approve {
            answering.approve = approve;
            answering.key = new_key();
        }
        answering.sending = true;
        let key = answering.key.clone();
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
            let _ = this.update(cx, |requests, cx| {
                let lost = matches!(
                    result,
                    Err(AddError::Connection(
                        Error::Unavailable | Error::Refused(500..=599)
                    ))
                );
                if lost {
                    // Its outcome is unknown: the next attempt repeats it.
                    if let Some(answering) = requests.answering.get_mut(&id) {
                        answering.sending = false;
                    }
                } else {
                    requests.answering.remove(&id);
                }
                match result {
                    Ok(closed) => {
                        requests.notes.remove(&id);
                        requests.show_closed(outcome(&machine, closed.outcome), cx);
                        requests.refresh(cx);
                    }
                    Err(error) => {
                        requests.notes.insert(id, failure(error));
                    }
                }
                cx.emit(Updated);
                cx.notify();
            });
        })
        .detach();
    }

    fn show_closed(&mut self, text: String, cx: &mut Context<Self>) {
        self.closed = Some(text);
        self._clear = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOWN).await;
            let _ = this.update(cx, |requests, cx| {
                requests.closed = None;
                cx.emit(Updated);
                cx.notify();
            });
        }));
    }
}

fn new_key() -> String {
    uuid::Uuid::now_v7().simple().to_string()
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
        AddError::Connection(Error::Unavailable | Error::Refused(500..=599)) => {
            NOT_ANSWERING.into()
        }
        AddError::Connection(Error::Refused(404)) => "That request no longer waits.".into(),
        AddError::Connection(Error::Refused(status)) => {
            format!("Agent Backbone refused the answer (status {status}).")
        }
        AddError::Connection(_) => "The answer or its reply wasn\u{2019}t valid.".into(),
    }
}

/// The six digits in two groups of three, as the joining machine shows them.
pub(super) fn spaced(number: &str) -> String {
    if number.len() == 6 && number.is_ascii() {
        format!("{} {}", &number[..3], &number[3..])
    } else {
        number.to_owned()
    }
}

/// When a request lapses, on this machine's clock.
pub(super) fn lapses(expires_at: &str) -> Option<String> {
    let at = chrono::DateTime::parse_from_rfc3339(expires_at).ok()?;
    Some(at.with_timezone(&chrono::Local).format("%H:%M").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_reads_in_two_groups() {
        assert_eq!(spaced("042917"), "042 917");
        assert_eq!(spaced("42917"), "42917");
    }

    #[test]
    fn a_lost_answer_asks_for_another_try_and_a_refusal_keeps_its_reason() {
        assert_eq!(
            failure(AddError::Connection(Error::Unavailable)),
            NOT_ANSWERING
        );
        assert_eq!(
            failure(AddError::Connection(Error::Refused(503))),
            NOT_ANSWERING
        );
        assert_eq!(
            failure(AddError::Refused("The request closed already.".into())),
            "The request closed already."
        );
    }

    #[test]
    fn each_outcome_names_the_machine() {
        assert_eq!(
            outcome("desktop", Outcome::Approved),
            "desktop joined the profile."
        );
        assert!(outcome("desktop", Outcome::Expired).contains("ask again"));
        assert!(lapses("2026-11-10T12:05:00Z").is_some());
        assert!(lapses("soon").is_none());
    }
}
