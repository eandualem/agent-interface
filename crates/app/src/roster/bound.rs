//! Roster polling owned by one verified profile connection.

use std::{
    io,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// Between reads without the push stream. Tests that wait for the next read
/// wait less, because the time itself is not the claim.
const POLL: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2_000 });
/// From the start of one read to the next while the push stream is open and
/// the last roster, swarms, machines and runs reads succeeded: the service's
/// heartbeat, and half the 30 seconds after which a roster or runs list is no
/// longer current. The stream carries states, waits and runs, but not an agent
/// leaving, a new issue without a new state, or swarms and machines.
const STREAMED: Duration = Duration::from_secs(15);
/// Between reads while no window shows the roster: the same, so it is never
/// stale when a window shows again, and that window reads at once.
const HIDDEN: Duration = STREAMED;
/// How long the service may take in a pass to say what it is. The runs and the
/// next roster wait for that.
const HEALTH: Duration = Duration::from_secs(2);
/// How many of the finished runs it dropped a worker remembers, so it does
/// not keep another window's stale copy of one.
const DROPPED: usize = 64;
/// How long Core may give no answer after it said that the profile's home moves:
/// each machine's service restarts at the end of that. Then it is an outage.
const RESTART: Duration = Duration::from_secs(30);

use agent_interface_roster::profiles::{
    Change, Connection, Error, Identity, RosterViews,
    home_move::HomeAway,
    runs::{Book, Runs},
};
use agent_interface_roster::{Snapshot, StreamCancel};

/// Order overview and detail reads by when they start, even when the
/// roster worker finishes much later than a pane's own record read.
pub(crate) fn next_read_seq() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Only a completed list request changes this, never a stream delta.
#[derive(Clone, Debug)]
pub(crate) struct Listing {
    pub seq: u64,
    pub views: Result<Arc<RosterViews>, Error>,
}

/// One complete observation, including the origin of retained stale metadata.
#[derive(Clone, Debug)]
pub struct BoundRosterUpdate {
    /// The verified instance that owns this worker and its cache.
    pub identity: Identity,
    /// Last successful roster, marked stale after a failed read.
    pub snapshot: Snapshot,
    pub(crate) listing: Option<Listing>,
    /// The latest failure category, without provider prose or credentials.
    pub error: Option<Error>,
    /// What Core says of the profile's home, while `error` is that it moves or
    /// has moved.
    pub away: Option<HomeAway>,
    /// Background runs as last read; kept as they were when a read fails.
    pub runs: Runs,
    /// What Core last said of the tmux on this computer, in its own words, while
    /// the server that runs there and its program do not fit together.
    pub tmux_mismatch: Option<String>,
    /// The run of Core whose answers the connection goes by. After another one
    /// started, what a window offers may differ.
    pub core_run: String,
}

/// An independent cache and polling worker for one immutable connection.
/// There is no operation to rebind a running worker to another profile.
pub struct BoundRosterSource {
    state: Arc<Mutex<Shown>>,
    /// True stops the polling worker; false asks it to read now.
    stop: mpsc::Sender<bool>,
    /// Cleared before a stop, so the worker starts no further runs read.
    polling: Arc<AtomicBool>,
    /// Whether a window shows the roster; reads are slowed while none does.
    shown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    /// Follows the Rust service's push stream, when the connection has one.
    stream: Option<(StreamCancel, JoinHandle<()>)>,
}

/// Scalar facts captured from a successful roster poll under the source lock
/// so runs listing and poll cadence never need a full [`Snapshot`] clone.
#[derive(Clone, Copy, Debug)]
struct PollFacts {
    observed_at: Option<std::time::Instant>,
    reported: bool,
    complete: bool,
}

impl PollFacts {
    fn from_snapshot(snapshot: &Snapshot) -> Self {
        Self {
            observed_at: snapshot.observed_at,
            reported: snapshot
                .details
                .values()
                .filter_map(|details| details.background)
                .any(|counts| counts.running.saturating_add(counts.queued) > 0),
            complete: snapshot.swarms_read && snapshot.machines_read,
        }
    }
}

impl BoundRosterSource {
    /// Read immediately, then two seconds after each completed attempt, or 15
    /// seconds after the start of a good read while the Rust service's push
    /// stream is open, and 15 seconds after each while no window shows the
    /// roster ([`Self::set_shown`]). The stream, when the connection has one, changes an
    /// agent's state or wait at once, and asks for a read at once for anything
    /// else and when it ends. What the service says of tmux and then the runs are
    /// read after each roster is published, so states never wait on them. The
    /// connection retains its verified identity and socket for this worker's
    /// lifetime. `wake` runs when an unread update becomes pending.
    pub fn start(connection: Connection, wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        let state = Arc::new(Mutex::new(Shown {
            update: BoundRosterUpdate {
                identity: connection.identity().clone(),
                snapshot: Snapshot::default(),
                listing: None,
                error: None,
                away: None,
                runs: Runs::default(),
                tmux_mismatch: None,
                core_run: connection.core_run(),
            },
            pending: false,
            applied: None,
        }));
        let wake: Arc<Mutex<Box<dyn Fn() + Send>>> = Arc::new(Mutex::new(Box::new(wake)));
        let (stop, stopped) = mpsc::channel();
        let (watched, refresh, streamed, stream_wake) = (
            connection.clone(),
            stop.clone(),
            Arc::clone(&state),
            Arc::clone(&wake),
        );
        let worker_state = Arc::clone(&state);
        let polling = Arc::new(AtomicBool::new(true));
        let wanted = Arc::clone(&polling);
        let streaming = Arc::new(AtomicBool::new(false));
        let open = Arc::clone(&streaming);
        let visible = Arc::new(AtomicBool::new(true));
        let in_view = Arc::clone(&visible);
        let worker = thread::Builder::new()
            .name("bound roster polling".into())
            .spawn(move || {
                // Ended runs survive a restart only as the IDs kept here.
                let profile = connection.identity().profile_id.clone();
                // The IDs this worker kept and those it dropped most
                // recently: only those may leave the file when it saves.
                let mut known = super::finished_runs::load(&profile);
                let mut book = Book::recalling(known.clone());
                let mut kept = book.finished_ids();
                // Since when Core gives no answer.
                let mut lost: Option<std::time::Instant> = None;
                let live = || wanted.load(Ordering::Relaxed);
                // Publish the runs only when the book changed.
                let show_runs = |runs: &Runs| {
                    let should_wake = {
                        let mut shown = lock(&worker_state);
                        if *runs != shown.update.runs {
                            shown.update.runs = runs.clone();
                            shown.mark_pending()
                        } else {
                            false
                        }
                    };
                    if should_wake {
                        (lock(&wake))();
                    }
                };
                loop {
                    let started = std::time::Instant::now();
                    lock(&worker_state).applied = Some(Vec::new());
                    let seq = next_read_seq();
                    let read = connection.roster_with_views();
                    let away = read
                        .as_ref()
                        .err()
                        .and_then(|error| connection.home_away(*error));
                    lost = match read {
                        Err(Error::Unavailable) => lost.or(Some(started)),
                        _ => None,
                    };
                    let (listed, should_wake) = {
                        let mut shown = lock(&worker_state);
                        let applied = shown.applied.take().unwrap_or_default();
                        match read {
                            Ok((mut snapshot, views)) => {
                                // The stream's changes during the read are at
                                // least as new as what it read.
                                for change in &applied {
                                    snapshot.apply(change);
                                }
                                shown.update.snapshot = snapshot;
                                shown.update.listing = Some(Listing { seq, views: Ok(Arc::new(views)) });
                                shown.update.error = None;
                                shown.update.away = None;
                            }
                            Err(error) => {
                                shown.update.snapshot.unavailable();
                                let unanswered = lost.map_or(Duration::ZERO, |at| at.elapsed());
                                let error = standing(shown.update.error, error, unanswered);
                                shown.update.error = Some(error);
                                shown.update.listing = Some(Listing { seq, views: Err(error) });
                                // It stands as long as its refusal does.
                                if away.is_some() || error.home_refusal().is_none() {
                                    shown.update.away = away;
                                }
                            }
                        }
                        // The pass's first publication already says whether the
                        // runs are too old to show, whatever the roster read did.
                        book.expire(shown.update.error);
                        if *book.runs() != shown.update.runs {
                            shown.update.runs = book.runs().clone();
                        }
                        let should_wake = shown.mark_pending();
                        let listed = shown
                            .update
                            .error
                            .is_none()
                            .then(|| PollFacts::from_snapshot(&shown.update.snapshot));
                        (listed, should_wake)
                    };
                    if should_wake {
                        (lock(&wake))();
                    }
                    if listed.is_some() && live() {
                        let health = connection.health_within(HEALTH);
                        // A terminal's check may have heard of the new run first.
                        let core_run = connection.core_run();
                        let should_wake = {
                            let mut shown = lock(&worker_state);
                            let mut news = shown.update.core_run != core_run;
                            shown.update.core_run = core_run;
                            // Without an answer, what was said before stands.
                            if let Ok(health) = health {
                                news |= shown.update.tmux_mismatch != health.tmux_mismatch;
                                shown.update.tmux_mismatch = health.tmux_mismatch;
                            }
                            news && shown.mark_pending()
                        };
                        if should_wake {
                            (lock(&wake))();
                        }
                    }
                    // Swarms and machines are not pushed either.
                    let mut good = listed.is_some_and(|facts| facts.complete);
                    if let Some(facts) = listed
                        && live()
                    {
                        // The new list shows before its ended runs are read.
                        let gone = book.list_for(&connection, facts.observed_at, facts.reported);
                        good &= !gone.missed();
                        show_runs(book.runs());
                        book.settle(&connection, gone, &live);
                        show_runs(book.runs());
                        // A failed save is tried again after the next read.
                        let ids = book.finished_ids();
                        if ids != kept {
                            for id in &ids {
                                if !known.contains(id) {
                                    known.push(id.clone());
                                }
                            }
                            match super::finished_runs::save(&profile, &ids, &known) {
                                Ok(()) => {
                                    remember(&mut known, &ids);
                                    kept = ids;
                                }
                                Err(error) => {
                                    // Bounded all the same, while saves fail.
                                    remember(&mut known, &ids);
                                    tracing::warn!(event = "finished_runs_not_kept", %error, "Ended runs not kept for the next start");
                                }
                            }
                        }
                    }
                    // A failed read is tried again soon: the stream's states
                    // wait for a good roster, and runs go stale 30 seconds
                    // after the last good list.
                    let refused = lock(&worker_state).update.error.filter(|_| lost.is_none());
                    let wait = if !in_view.load(Ordering::Relaxed) {
                        HIDDEN
                    } else if let Some(wait) = refused.and_then(home_wait) {
                        wait
                    } else if good && streaming.load(Ordering::Relaxed) {
                        STREAMED.saturating_sub(started.elapsed()).max(POLL)
                    } else {
                        POLL
                    };
                    match stopped.recv_timeout(wait) {
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        // Several changes at once need one read; a stop among
                        // them still stops.
                        Ok(false) => {
                            if stopped.try_iter().any(|stop| stop) {
                                break;
                            }
                        }
                        Ok(true) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })?;
        let mut source = Self {
            state,
            stop,
            polling,
            shown: visible,
            worker: Some(worker),
            stream: None,
        };
        // Without a stream worker the roster is still polled.
        source.stream = watch(watched, refresh, streamed, stream_wake, open)
            .map(Some)
            .unwrap_or_else(|error| {
                tracing::warn!(event = "roster_stream_not_started", %error, "Agent state stream not followed");
                None
            });
        Ok(source)
    }

    /// Slow the reads while no window shows the roster; shown again, read at once.
    pub fn set_shown(&self, shown: bool) {
        if self.shown.swap(shown, Ordering::Relaxed) != shown && shown {
            self.read_now();
        }
    }

    /// Read at once, or right after the read that is out.
    pub fn read_now(&self) {
        let _ = self.stop.send(false);
    }

    /// Take the newest complete update. Failures replace unread successes and
    /// preserve only this worker's last successful observation and timestamp.
    pub fn take_update(&self) -> Option<BoundRosterUpdate> {
        lock(&self.state).take()
    }
}

/// After a save of `ids`: what the file holds of this worker's, and the runs
/// it dropped most recently, so another window's stale copy of one is not
/// kept; older ones are forgotten.
fn remember(known: &mut Vec<String>, ids: &[String]) {
    known.retain(|id| !ids.contains(id));
    let older = known.len().saturating_sub(DROPPED);
    known.drain(..older);
    known.extend(ids.iter().cloned());
}

/// The failure to report after `error`. A refusal stands until a read
/// succeeds: a later read that could not be made does not replace it. Only that
/// the home moves does not outlast [`RESTART`] without an answer.
fn standing(reported: Option<Error>, error: Error, unanswered: Duration) -> Error {
    match reported {
        Some(Error::HomeMoving { .. }) if unanswered >= RESTART => error,
        Some(refusal) if refusal != Error::Unavailable && error == Error::Unavailable => refusal,
        _ => error,
    }
}

/// When to ask again after `error`, if it is about the profile's home: when Core
/// says, and seldom where asking again does not help.
fn home_wait(error: Error) -> Option<Duration> {
    match error {
        Error::HomeMoving { retry_after } => Some(Duration::from_secs(retry_after)),
        Error::HomeMoved => Some(HIDDEN),
        _ => None,
    }
}

/// Follow the connection's push stream on a worker of its own, applying each
/// agent's state and wait to `shown` and asking the polling worker for a read
/// for any other change, or one `shown` can't take. `open` is true from the
/// stream's first frame until it ends, when a read is asked for at once. The
/// stream is opened again two seconds after it breaks, or as seldom as the reads
/// while the profile's home is away, and not again once the service says it has
/// none.
fn watch(
    connection: Connection,
    refresh: mpsc::Sender<bool>,
    state: Arc<Mutex<Shown>>,
    wake: Arc<Mutex<Box<dyn Fn() + Send>>>,
    open: Arc<AtomicBool>,
) -> io::Result<(StreamCancel, JoinHandle<()>)> {
    let cancel = StreamCancel::new();
    let wanted = cancel.clone();
    let worker = thread::Builder::new()
        .name("bound roster stream".into())
        .spawn(move || {
            while wanted.is_live() {
                let ended = connection.watch_with_cancel(&wanted, &mut |change| {
                    open.store(true, Ordering::Relaxed);
                    let (should_wake, should_refresh) = {
                        let mut shown = lock(&state);
                        // A failed read's stale roster waits for a good one.
                        if shown.update.error.is_none() && shown.update.snapshot.apply(&change) {
                            // An older service doesn't push the issue an agent
                            // works on, so its new state shows at once and is
                            // read again behind it.
                            let read = matches!(change, Change::State { issue: None, .. });
                            if let Some(applied) = &mut shown.applied {
                                applied.push(change);
                            }
                            (shown.mark_pending(), read)
                        } else {
                            (false, true)
                        }
                    };
                    if should_wake {
                        (lock(&wake))();
                    }
                    if should_refresh {
                        let _ = refresh.send(false);
                    }
                });
                // What the stream would have pushed while it is down is read.
                if open.swap(false, Ordering::Relaxed) {
                    let _ = refresh.send(false);
                }
                if ended == Err(Error::Unsupported) {
                    break;
                }
                if wanted.is_live() {
                    tracing::debug!(event = "roster_stream_ended", reason = ?ended, "Agent state stream ended");
                    let wait = lock(&state).update.error.and_then(home_wait);
                    thread::park_timeout(wait.unwrap_or(Duration::from_secs(2)));
                }
            }
        })?;
    Ok((cancel, worker))
}

/// The update both workers change, under one lock, so each publication is
/// whole and full clones are deferred until the UI takes the latest update.
struct Shown {
    update: BoundRosterUpdate,
    /// Whether `update` holds unread changes since the last [`Self::take`].
    pending: bool,
    /// The stream's changes since the roster read that is out began; none
    /// between reads.
    applied: Option<Vec<Change>>,
}

impl Shown {
    /// Mark `update` pending and return whether the caller should wake the UI
    /// (true only on the empty-to-pending transition).
    fn mark_pending(&mut self) -> bool {
        !std::mem::replace(&mut self.pending, true)
    }

    /// Copy the latest consistent update and clear `pending` under the same lock.
    fn take(&mut self) -> Option<BoundRosterUpdate> {
        if !self.pending {
            return None;
        }
        self.pending = false;
        Some(self.update.clone())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for BoundRosterSource {
    fn drop(&mut self) {
        self.polling.store(false, Ordering::Relaxed);
        let _ = self.stop.send(true);
        if let Some((cancel, worker)) = self.stream.take() {
            cancel.stop();
            worker.thread().unpark();
            let _ = worker.join();
        }
        if let Some(worker) = self.worker.take() {
            // The in-flight bounded request finishes before this handle drops.
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests;
