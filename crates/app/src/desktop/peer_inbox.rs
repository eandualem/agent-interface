//! One owner-bound overview and invalidation stream per verified profile connection.
use agent_interface_roster::profiles::{AddError, Connection, Error, peers as api};
use futures::{StreamExt, channel::mpsc};
use gpui::{App, Context, Entity, Task};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const UNSUPPORTED: &str = "This Agent Interface Core version doesn\u{2019}t offer Connections.";
const NOT_ANSWERING: &str = "Agent Interface Core isn\u{2019}t answering. Try again.";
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
        Error::HomeMoving { .. } | Error::HomeMoved => {
            error.home_refusal().unwrap_or(NOT_ANSWERING).into()
        }
        Error::NotReady => "The profile isn\u{2019}t ready yet.".into(),
        Error::Invalid => "The request or its reply wasn\u{2019}t valid.".into(),
        Error::Refused(status) => {
            format!("Agent Interface Core refused the request (status {status}).")
        }
    }
}

/// Whether `error` is Core that could not be reached or did not answer
/// in time, rather than a refusal.
fn lost(error: Error) -> bool {
    error == Error::Unavailable
}

/// [`failure`] for the overview: without its route, the service has no Connections,
/// and that the profile's home is away the profile's line says.
fn overview_failure(error: Error) -> Option<String> {
    match error {
        Error::Refused(404) => Some(UNSUPPORTED.into()),
        _ => (!error.home_is_away()).then(|| failure(error)),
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
    Disconnect(api::Generation),
    /// The connect popover.
    Connect,
}

#[derive(PartialEq)]
pub(super) struct Summary {
    pub overview: api::Overview,
    counts: HashMap<String, usize>,
    connected: HashSet<String>,
}

impl Summary {
    #[cfg(test)]
    pub(super) fn from_overview(overview: api::Overview) -> Self {
        Self::with_counts(overview, HashMap::new())
    }

    /// A summary from records already at hand, such as the pane's preview.
    pub(super) fn with_counts(overview: api::Overview, counts: HashMap<String, usize>) -> Self {
        let connected = overview
            .connections
            .iter()
            .filter(|p| p.state == "connected")
            .map(|p| p.connection.peer_id.clone())
            .collect();
        Self {
            overview,
            counts,
            connected,
        }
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
        Ok(Self::with_counts(overview, counts))
    }

    pub fn is_connected(&self, peer_id: &str) -> bool {
        self.connected.contains(peer_id)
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
            .filter(|r| {
                r.direction == api::Direction::Outgoing
                    && r.state == "declined"
                    && !self.is_connected(&r.peer_id)
            })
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

pub(super) type Sources = super::connections::SharedEntities<Inbox>;

pub(super) struct Inbox {
    pub summary: Option<Arc<Summary>>,
    /// Serial of the latest overview request, including any still in flight.
    pub read_started: u64,
    /// Request that supplied the current summary. Failed reads never advance it.
    pub summary_read: u64,
    pub error: Option<String>,
    pub read_at: Option<String>,
    /// Whether `error` is a read or stream that could not be made, not a
    /// refusal.
    lost: bool,
    /// Whether the update stream is open and the last overview read under it came.
    current: bool,
    service: Connection,
    alive: agent_interface_roster::StreamCancel,
    online: Arc<AtomicBool>,
    /// Whether the update stream last ended refused.
    refused: Arc<AtomicBool>,
    /// Whether Core reported the peer-connections stream route unsupported (404).
    unsupported: Arc<AtomicBool>,
    /// Whether the update stream was last refused because the profile's home is
    /// away.
    away: Arc<AtomicBool>,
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
    /// Whether the overview is missing because Core did not answer or
    /// its updates stopped, rather than because it refused.
    pub fn not_answering(&self) -> bool {
        self.lost && self.error.is_some()
    }

    /// Whether the summary is kept up to date. While the profile's home is away it
    /// isn't, though no error says so.
    pub fn is_current(&self) -> bool {
        self.current
    }

    pub fn profile_id(&self) -> &str {
        &self.service.identity().profile_id
    }

    pub fn shared(connection: &Connection, cx: &mut App) -> Entity<Self> {
        super::connections::shared_entity(
            connection.connection_key(),
            |cx| Self::new(connection.clone(), cx),
            cx,
        )
    }

    fn new(service: Connection, cx: &mut Context<Self>) -> Self {
        let alive = agent_interface_roster::StreamCancel::new();
        let online = Arc::new(AtomicBool::new(false));
        let opened = online.clone();
        let refused = Arc::new(AtomicBool::new(false));
        let ended = refused.clone();
        let unsupported = Arc::new(AtomicBool::new(false));
        let unsupported_flag = unsupported.clone();
        let away = Arc::new(AtomicBool::new(false));
        let gone = away.clone();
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
                    if matches!(watched, Err(Error::Unsupported)) {
                        unsupported_flag.store(true, Ordering::Release);
                        ended.store(true, Ordering::Release);
                        opened.store(false, Ordering::Release);
                        let _ = tx.try_send(());
                        return;
                    }
                    // A stream's refusal is its status alone, so a read says
                    // whether the profile's home is away.
                    let said = match watched {
                        Err(Error::Refused(409 | 503)) => c.verify().err(),
                        _ => None,
                    };
                    gone.store(said.is_some_and(Error::home_is_away), Ordering::Release);
                    // A move ends by itself, so it is not waited for longer.
                    let refused = watched.is_err_and(|e| !lost(e))
                        && !matches!(said, Some(Error::HomeMoving { .. }));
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
            while rx.next().await.is_some() {
                if this.update(cx, |inbox, cx| inbox.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            summary: None,
            read_started: 0,
            summary_read: 0,
            error: worker.err().map(|e| e.to_string()),
            read_at: None,
            lost: false,
            current: false,
            service,
            alive,
            online,
            refused,
            unsupported,
            away,
            reading: false,
            dirty: false,
            _events: events,
        }
    }

    /// Both editors use the same profile-bound write and refusal wording.
    pub fn rename(
        &self,
        peer: String,
        name: Option<String>,
        cx: &App,
    ) -> Task<Result<Option<String>, String>> {
        let service = self.service.clone();
        cx.background_executor().spawn(async move {
            let key = uuid::Uuid::now_v7().simple().to_string();
            match service.rename_peer(&peer, name.as_deref(), &key) {
                Ok(saved) if saved.peer_id == peer => Ok(saved.local_name),
                Ok(_) => Err(failure(Error::Invalid)),
                Err(AddError::Refused(reason)) => Err(reason),
                Err(AddError::NeedsPro(feature)) => Err(feature.needs_pro().into()),
                Err(AddError::Connection(error)) => Err(failure(error)),
            }
        })
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.online.load(Ordering::Acquire) {
            let (error, lost) = if self.unsupported.load(Ordering::Acquire) {
                (Some(UNSUPPORTED), false)
            } else if self.away.load(Ordering::Acquire) {
                (None, false)
            } else {
                (
                    Some("Agent Interface Core isn\u{2019}t sending updates. Reconnecting\u{2026}"),
                    !self.refused.load(Ordering::Acquire),
                )
            };
            // Each failed attempt says the same; only a change redraws.
            let was_current = std::mem::take(&mut self.current);
            if was_current || self.error.as_deref() != error || self.lost != lost {
                self.error = error.map(Into::into);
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
        self.read_started += 1;
        let c = self.service.clone();
        let read =
            crate::desktop::profile_reads::owned(cx, &self.service, move || Summary::read(&c));
        cx.spawn(async move |this, cx| {
            let result = read.await.unwrap_or(Err(Error::Unavailable));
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
                            changed = inbox.summary.as_deref() != Some(&summary) || !inbox.current;
                            inbox.summary = Some(Arc::new(summary));
                            inbox.summary_read = inbox.read_started;
                            inbox.error = None;
                            inbox.lost = false;
                            inbox.current = true;
                            inbox.read_at = Some(chrono::Local::now().format("%H:%M").to_string());
                            read = true;
                        }
                        Err(error) => {
                            let unreached = lost(error);
                            let error = overview_failure(error);
                            changed = std::mem::take(&mut inbox.current)
                                || inbox.lost != unreached
                                || inbox.error != error;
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

pub(super) fn attention(profile: &str, cx: &App) -> Option<String> {
    let sources = cx.try_global::<Sources>()?;
    sources.values().find_map(|e| {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roster::content::tests::{Reply, provider};
    use serde_json::json;

    #[test]
    fn refused_404_distinguishes_overview_from_item_and_summary_tracks_attention_counts() {
        assert_eq!(
            failure(Error::Refused(404)),
            "That request or connection no longer exists."
        );
        assert_eq!(
            overview_failure(Error::Refused(404)).as_deref(),
            Some(UNSUPPORTED)
        );

        let mut overview = api::Overview {
            local_id: format!("v1:{}", "0".repeat(64)),
            invitations: vec![
                api::Invitation {
                    request_id: "r-in".into(),
                    peer_id: format!("v1:{}", "1".repeat(64)),
                    display_name: None,
                    direction: api::Direction::Incoming,
                    expires_at: "2026-01-01T00:00:00Z".into(),
                    state: "pending".into(),
                    ended: None,
                    generation: None,
                    requested_at: None,
                    answered_at: None,
                    delivery: None,
                    local_name: None,
                },
                api::Invitation {
                    request_id: "r-dec".into(),
                    peer_id: format!("v1:{}", "2".repeat(64)),
                    display_name: None,
                    direction: api::Direction::Outgoing,
                    expires_at: "2026-01-01T00:00:00Z".into(),
                    state: "declined".into(),
                    ended: None,
                    generation: None,
                    requested_at: None,
                    answered_at: None,
                    delivery: None,
                    local_name: None,
                },
            ],
            connections: Vec::new(),
            pending_reviews: 2,
            pending_share_reviews: 1,
            relay: None,
        };
        let summary = Summary::from_overview(overview.clone());
        assert_eq!(summary.reviews(), 3);
        assert_eq!(summary.requests(), 1);
        assert_eq!(summary.declined_outgoing(), 1);
        assert!(summary.attention());
        assert_eq!(summary.label(), "3 review · 1 req · 1 declined");

        overview.pending_reviews = 0;
        overview.pending_share_reviews = 0;
        overview.invitations.remove(0);
        let declined_only = Summary::from_overview(overview.clone());
        assert!(declined_only.attention());
        assert_eq!(declined_only.label(), "1 declined");

        overview.invitations.clear();
        let quiet = Summary::from_overview(overview);
        assert!(!quiet.attention());
        assert_eq!(quiet.label(), "0 connected");
    }

    #[test]
    fn summary_read_pages_reviews_and_shares_and_rejects_cursor_cycles() {
        let peer_id = format!("v1:{}", "a".repeat(64));
        let overview_body = json!({
            "local_id": format!("v1:{}", "0".repeat(64)),
            "invitations": [],
            "connections": [],
            "pending_reviews": 2,
            "pending_share_reviews": 1
        });
        let page1 = json!({
            "items": [{
                "message": {
                    "connection": {"peer_id": peer_id, "generation": "gen-1"},
                    "message_id": "m1",
                    "direction": "incoming",
                    "text": "one",
                    "submitted_at": "2026-01-01T00:00:00Z",
                    "expires_at": "2026-01-08T00:00:00Z",
                    "state": "pending_review",
                    "receipt": {"kind": "missing"}
                },
                "queued_at": "2026-01-01T00:00:00Z"
            }],
            "shares": [{
                "share_id": "sh1",
                "connection": {"peer_id": peer_id, "generation": "gen-1"},
                "direction": "incoming",
                "kind": "document",
                "title": "Doc",
                "size_bytes": 42,
                "content_sha256": "0".repeat(64),
                "state": "pending_review",
                "submitted_at": "2026-01-01T00:00:00Z",
                "expires_at": "2026-01-08T00:00:00Z"
            }],
            "older": "cur-2"
        });
        let page2 = json!({
            "items": [{
                "message": {
                    "connection": {"peer_id": peer_id, "generation": "gen-2"},
                    "message_id": "m2",
                    "direction": "outgoing",
                    "text": "two",
                    "submitted_at": "2026-01-01T00:00:00Z",
                    "expires_at": "2026-01-08T00:00:00Z",
                    "state": "pending_review",
                    "receipt": {"kind": "missing"}
                },
                "queued_at": "2026-01-01T00:00:00Z"
            }],
            "shares": [],
            "older": null
        });

        let (_dir, conn, server) = provider(
            "a",
            vec![
                Reply::ok("/api/peer-connections", overview_body.clone()),
                Reply::ok("/api/peer-connections/reviews", page1.clone()),
                Reply::ok("/api/peer-connections/reviews?before=cur-2", page2),
                // Second read triggers a repeated cursor cycle -> Error::Invalid.
                Reply::ok("/api/peer-connections", overview_body),
                Reply::ok("/api/peer-connections/reviews", page1.clone()),
                Reply::ok("/api/peer-connections/reviews?before=cur-2", page1),
            ],
        );

        let summary = Summary::read(&conn).expect("paged summary");
        assert_eq!(summary.reviews(), 3);
        assert_eq!(summary.count("gen-1"), 2); // 1 message + 1 share
        assert_eq!(summary.count("gen-2"), 1);

        assert_eq!(Summary::read(&conn).err(), Some(Error::Invalid));
        server.join().unwrap();
    }

    #[gpui::test]
    fn inbox_surfaces_unsupported_on_404_stream_and_overview(cx: &mut gpui::TestAppContext) {
        use crate::desktop::tests::{FakeCore, FakeReply, allow_external_wakes};
        use gpui::AppContext as _;
        use std::time::{Duration, Instant};

        allow_external_wakes(cx);
        let stream_path = "/api/stream?kinds=peer.connections.changed,resync";
        let core = FakeCore::start("peer-inbox-404");
        core.route("GET", stream_path, FakeReply::raw(404, ""));
        let inbox = cx.new(|cx| Inbox::new(core.connection(), cx));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if inbox.read_with(cx, |inbox, _| inbox.error.is_some()) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for inbox error"
            );
            std::thread::yield_now();
        }
        let error = inbox.read_with(cx, |inbox, _| inbox.error.clone());
        let requests = core.requests();
        drop(inbox);
        cx.run_until_parked();
        drop(core);
        assert!(
            requests
                .iter()
                .any(|r| r.method == "GET" && r.path == stream_path),
            "expected GET {stream_path} request, saw: {requests:?}"
        );
        assert!(
            !requests.iter().any(|r| r.path == "/api/peer-connections"),
            "expected zero /api/peer-connections requests before hello, saw: {requests:?}"
        );
        assert_eq!(
            error.as_deref(),
            Some(UNSUPPORTED),
            "expected UNSUPPORTED on 404 stream instead of Reconnecting loop"
        );
    }
}
