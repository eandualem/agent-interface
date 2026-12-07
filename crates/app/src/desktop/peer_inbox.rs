//! One owner-bound overview and invalidation stream per verified profile connection.
use agent_interface_roster::profiles::{Connection, ConnectionKey, Error, peers as api};
use futures::{StreamExt, channel::mpsc};
use gpui::{App, AppContext, Context, Entity, Global, Task, WeakEntity};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const UNSUPPORTED: &str = "This Agent Backbone version doesn\u{2019}t offer Connections.";
const NOT_ANSWERING: &str = "Agent Backbone isn\u{2019}t answering. Try again.";
/// Quarter seconds between attempts to open the update stream, and the most
/// they grow to while the service refuses it.
const RETRY: u32 = 12;
const RETRY_REFUSED_MAX: u32 = 240;

/// What the person reads when a Connections request fails.
pub(super) fn failure(error: Error) -> String {
    match error {
        Error::Unavailable | Error::Refused(500..=599) => NOT_ANSWERING.into(),
        Error::Unsupported | Error::Outdated(_) | Error::VersionUnknown | Error::Earlier => {
            UNSUPPORTED.into()
        }
        Error::Refused(404) => "That request or connection no longer exists.".into(),
        Error::BindingRequired | Error::BindingMismatch | Error::RegistrationChanged => {
            "This workspace no longer matches its profile. Open the workspace again.".into()
        }
        Error::NotReady => "The profile isn\u{2019}t ready yet.".into(),
        Error::Invalid => "The request or its reply wasn\u{2019}t valid.".into(),
        Error::Refused(status) => format!("Agent Backbone refused the request (status {status})."),
    }
}

/// Whether `error` is Backbone that could not be reached or did not answer
/// in time, rather than a refusal.
fn lost(error: Error) -> bool {
    error == Error::Unavailable
}

/// [`failure`] for the overview: without its route, the service has no Connections.
fn overview_failure(error: Error) -> String {
    match error {
        Error::Refused(404) => UNSUPPORTED.into(),
        _ => failure(error),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    Request(String),
    Peer(api::Generation),
}

/// What opening Connections from the panel shows once its pane is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Opening {
    Peer(Selection),
    /// The connect popover.
    Connect,
}

#[derive(PartialEq)]
pub(super) struct Summary {
    pub overview: api::Overview,
    counts: HashMap<String, usize>,
}

impl Summary {
    #[cfg(test)]
    pub(super) fn from_overview(overview: api::Overview) -> Self {
        Self::with_counts(overview, HashMap::new())
    }

    /// A summary from records already at hand, such as the pane's preview.
    pub(super) fn with_counts(overview: api::Overview, counts: HashMap<String, usize>) -> Self {
        Self { overview, counts }
    }

    fn read(c: &Connection) -> Result<Self, Error> {
        let overview = c.peer_overview()?;
        let mut counts = HashMap::new();
        if overview.pending_reviews > 0 || overview.pending_share_reviews > 0 {
            let mut before = None;
            let mut seen = HashSet::new();
            loop {
                let page = c.peer_reviews(before.as_deref())?;
                // Every share waiting comes on the first page.
                for share in page.shares {
                    *counts.entry(share.connection.generation).or_default() += 1;
                }
                for review in page.items {
                    *counts
                        .entry(review.message.connection.generation)
                        .or_default() += 1;
                }
                let Some(cursor) = page.older else {
                    break;
                };
                if !seen.insert(cursor.clone()) {
                    return Err(Error::Invalid);
                }
                before = Some(cursor);
            }
        }
        Ok(Self { overview, counts })
    }

    /// Messages and shares from peers waiting for the owner's review.
    pub fn reviews(&self) -> usize {
        self.overview.pending_reviews + self.overview.pending_share_reviews
    }

    /// Messages and shares waiting for review on the connection `generation`.
    pub fn count(&self, generation: &str) -> usize {
        self.counts.get(generation).copied().unwrap_or(0)
    }

    pub fn requests(&self) -> usize {
        self.overview
            .invitations
            .iter()
            .filter(|r| r.state == "pending" && r.direction == api::Direction::Incoming)
            .count()
    }

    pub fn declined_outgoing(&self) -> usize {
        self.overview
            .invitations
            .iter()
            .filter(|r| r.direction == api::Direction::Outgoing && r.state == "declined")
            .count()
    }

    pub fn attention(&self) -> bool {
        self.reviews() > 0 || self.requests() > 0 || self.declined_outgoing() > 0
    }

    pub fn label(&self) -> String {
        let reviews = self.reviews();
        let requests = self.requests();
        let declined = self.declined_outgoing();
        let mut labels = Vec::new();
        if reviews > 0 {
            labels.push(format!("{reviews} review"));
        }
        if requests > 0 {
            labels.push(format!("{requests} req"));
        }
        if declined > 0 {
            labels.push(format!("{declined} declined"));
        }
        if labels.is_empty() {
            format!(
                "{} connected",
                self.overview
                    .connections
                    .iter()
                    .filter(|p| p.state == "connected")
                    .count()
            )
        } else {
            labels.join(" · ")
        }
    }
}

/// Sent after every overview read and on every change of the stream's
/// state, for the Connections pane, which reads a connection's history
/// again then. Windows, which draw only the summary and whether it failed,
/// are notified only when those change.
pub(super) struct Updated;
impl gpui::EventEmitter<Updated> for Inbox {}

#[derive(Default)]
pub(super) struct Sources(HashMap<ConnectionKey, WeakEntity<Inbox>>);
impl Global for Sources {}

pub(super) struct Inbox {
    pub summary: Option<Arc<Summary>>,
    pub error: Option<String>,
    pub read_at: Option<String>,
    /// Whether `error` is a read or stream that could not be made, not a
    /// refusal.
    lost: bool,
    service: Connection,
    alive: agent_interface_roster::StreamCancel,
    online: Arc<AtomicBool>,
    /// Whether the update stream last ended refused.
    refused: Arc<AtomicBool>,
    reading: bool,
    dirty: bool,
    _events: Task<()>,
}

impl Drop for Inbox {
    fn drop(&mut self) {
        self.alive.stop();
    }
}

impl Inbox {
    /// Whether the overview is missing because Backbone did not answer or
    /// its updates stopped, rather than because it refused.
    pub fn not_answering(&self) -> bool {
        self.lost && self.error.is_some()
    }

    pub fn profile_id(&self) -> &str {
        &self.service.identity().profile_id
    }

    pub fn shared(connection: &Connection, cx: &mut App) -> Entity<Self> {
        let key = connection.connection_key();
        if let Some(existing) = cx
            .try_global::<Sources>()
            .and_then(|s| s.0.get(&key))
            .and_then(|e| e.upgrade())
        {
            return existing;
        }
        let inbox = cx.new(|cx| Self::new(connection.clone(), cx));
        if !cx.has_global::<Sources>() {
            cx.set_global(Sources::default());
        }
        let sources = cx.global_mut::<Sources>();
        sources.0.retain(|_, e| e.upgrade().is_some());
        sources.0.insert(key, inbox.downgrade());
        inbox
    }

    fn new(service: Connection, cx: &mut Context<Self>) -> Self {
        let alive = agent_interface_roster::StreamCancel::new();
        let online = Arc::new(AtomicBool::new(false));
        let opened = online.clone();
        let refused = Arc::new(AtomicBool::new(false));
        let ended = refused.clone();
        let running = alive.clone();
        let c = service.clone();
        let (mut tx, mut rx) = mpsc::channel(1);
        let worker = std::thread::Builder::new()
            .name("peer-connections".into())
            .spawn(move || {
                let mut cursor = None;
                // Quarter seconds before the next attempt: 3 s, doubling up
                // to a minute while the service keeps refusing.
                let mut wait = RETRY;
                while running.is_live() {
                    let watched = c.watch_peers_with_cancel(&mut cursor, &running, &mut || {
                        // A refusal stands until the stream opens again.
                        ended.store(false, Ordering::Release);
                        opened.store(true, Ordering::Release);
                        let _ = tx.try_send(());
                    });
                    if !running.is_live() {
                        break;
                    }
                    let refused = watched.is_err_and(|e| !lost(e));
                    if refused {
                        ended.store(true, Ordering::Release);
                    }
                    // An opened stream, or one that ended unrefused, starts
                    // the wait again.
                    let was_open = opened.swap(false, Ordering::AcqRel);
                    if !refused || was_open {
                        wait = RETRY;
                    }
                    let _ = tx.try_send(());
                    let quarters = wait;
                    if refused {
                        wait = (wait * 2).min(RETRY_REFUSED_MAX);
                    }
                    for _ in 0..quarters {
                        if !running.is_live() {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                }
            });
        let events = cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                if this.update(cx, |inbox, cx| inbox.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            summary: None,
            error: worker.err().map(|e| e.to_string()),
            read_at: None,
            lost: false,
            service,
            alive,
            online,
            refused,
            reading: false,
            dirty: false,
            _events: events,
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.online.load(Ordering::Acquire) {
            let error = "Agent Backbone isn\u{2019}t sending updates. Reconnecting\u{2026}";
            let lost = !self.refused.load(Ordering::Acquire);
            // Each failed attempt says the same; only a change redraws.
            if self.error.as_deref() != Some(error) || self.lost != lost {
                self.error = Some(error.into());
                self.lost = lost;
                cx.emit(Updated);
                cx.notify();
            }
            return;
        }
        if self.reading {
            self.dirty = true;
            return;
        }
        self.reading = true;
        let c = self.service.clone();
        let read = cx
            .background_executor()
            .spawn(async move { Summary::read(&c) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |inbox, cx| {
                inbox.reading = false;
                // Whether what is drawn changed, for the global and the
                // windows, and whether the Connections pane is told: after
                // every overview read, but a repeated failure, or a read the
                // stream's end discarded, changes nothing it shows.
                let mut changed = false;
                let mut read = false;
                if inbox.online.load(Ordering::Acquire) {
                    match result {
                        Ok(summary) => {
                            changed =
                                inbox.summary.as_deref() != Some(&summary) || inbox.error.is_some();
                            inbox.summary = Some(Arc::new(summary));
                            inbox.error = None;
                            inbox.lost = false;
                            inbox.read_at = Some(chrono::Local::now().format("%H:%M").to_string());
                            read = true;
                        }
                        Err(error) => {
                            let unreached = lost(error);
                            let error = Some(overview_failure(error));
                            changed = inbox.lost != unreached || inbox.error != error;
                            inbox.lost = unreached;
                            inbox.error = error;
                        }
                    }
                }
                if changed && cx.has_global::<Sources>() {
                    let _ = cx.global_mut::<Sources>();
                }
                if std::mem::take(&mut inbox.dirty) {
                    inbox.refresh(cx);
                }
                // Each read follows the stream's word of a change, its
                // opening or an explicit refresh, never a timer: a change
                // the overview does not show, such as a connection's
                // history, is read again by the Connections pane.
                if read || changed {
                    cx.emit(Updated);
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Sources {
    pub fn attention(profile: &str, cx: &App) -> Option<String> {
        let sources = cx.try_global::<Sources>()?;
        sources
            .0
            .values()
            .filter_map(|s| s.upgrade())
            .find_map(|e| {
                let inbox = e.read(cx);
                (inbox.service.identity().profile_id == profile)
                    .then(|| {
                        inbox
                            .summary
                            .as_ref()
                            .filter(|s| s.attention())
                            .map(|s| s.label())
                    })
                    .flatten()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_backbone_out_of_reach_is_not_answering() {
        assert!(lost(Error::Unavailable));
        for refusal in [
            Error::Refused(503),
            Error::Refused(404),
            Error::BindingMismatch,
            Error::Unsupported,
        ] {
            assert!(!lost(refusal));
        }
    }

    #[test]
    fn a_service_without_connections_says_so() {
        assert_eq!(overview_failure(Error::Refused(404)), UNSUPPORTED);
        assert_eq!(failure(Error::Unsupported), UNSUPPORTED);
        assert_ne!(failure(Error::Refused(404)), UNSUPPORTED);
    }

    #[test]
    fn summary_label_reports_declined_outgoing_invitation() {
        let summary = Summary {
            overview: api::Overview {
                local_id: "peer_local".into(),
                pending_reviews: 0,
                pending_share_reviews: 0,
                invitations: vec![api::Invitation {
                    request_id: "req_1".into(),
                    direction: api::Direction::Outgoing,
                    peer_id: "peer_remote".into(),
                    display_name: Some("Remote".into()),
                    expires_at: "2026-11-23T00:00:00Z".into(),
                    state: "declined".into(),
                    generation: None,
                }],
                connections: Vec::new(),
            },
            counts: HashMap::new(),
        };
        assert!(summary.attention());
        assert_eq!(summary.label(), "1 declined");
    }
}
