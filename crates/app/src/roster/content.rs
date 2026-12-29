//! Retained-content polling pinned to one verified connection for its lifetime.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use agent_interface_roster::{
    profiles::{Connection, Error as ProfileError},
    views::{Request, content},
};

/// A content observation and the selection generation that requested it.
#[derive(Clone, Debug)]
pub struct BoundContentUpdate {
    /// Changes on every selection/visibility change, even for repeated requests.
    pub generation: u64,
    /// Original full connection identity, request and result.
    pub read: content::Read,
}

struct State {
    request: Request,
    generation: u64,
    /// Bumped by a new request or invalidation (not hide/show via
    /// [`BoundContentSource::set_active`]), so reopening a kept quick view can
    /// still probe reusable feeds via `read_knowing` instead of redownloading
    /// every page from scratch.
    request_generation: u64,
    active: bool,
    streamed: bool,
    stopped: bool,
    #[cfg(test)]
    remaining: Option<Duration>,
    #[cfg(test)]
    simulated: bool,
    /// Whether the current explicit request (`Document`) has already completed
    /// a successful read, so hiding and revealing the pane keeps it without
    /// re-fetching the immutable body until an explicit `set_request`.
    satisfied: bool,
    update: Option<BoundContentUpdate>,
}

impl State {
    fn wants(&self, generation: u64) -> bool {
        !self.stopped && self.active && self.generation == generation
    }
}

/// How long a reusable request's last full read is trusted before it is
/// read whole again, so what a check of the newest answer cannot see, such
/// as an agent's new name, still shows.
const READ_WHOLE: Duration = Duration::from_secs(60);

/// A private worker and pending-result slot; it cannot be rebound to a profile.
pub struct BoundContentSource {
    state: Arc<(Mutex<State>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

fn ensure_private_dir(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        match std::fs::symlink_metadata(directory) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => {
                return Err(io::Error::other(
                    "document staging path is not a private directory",
                ));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(directory)?;
            }
            Err(err) => return Err(err),
        }
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(directory)
    }
}

impl BoundContentSource {
    /// Read immediately, then `every` after each read, except explicit Documents:
    /// one is read again only while the profile's home is away, and while Core
    /// doesn't answer right after that, as when it restarts.
    /// Started inactive, it makes no read until [`Self::set_active`].
    /// `wake` belongs to the original owner and runs after publishing an update.
    /// Streamed Documents stage into an unnamed private file inside
    /// `staging_dir` (created `0700` beside app settings on first streamed
    /// Document read); `None` or a failed folder refuses rather than falling
    /// back to the system temporary directory.
    pub fn start(
        connection: Connection,
        request: Request,
        every: Duration,
        active: bool,
        staging_dir: Option<PathBuf>,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let state = Arc::new((
            Mutex::new(State {
                request,
                generation: 0,
                request_generation: 0,
                active,
                streamed: false,
                stopped: false,
                #[cfg(test)]
                remaining: None,
                #[cfg(test)]
                simulated: false,
                satisfied: false,
                update: None,
            }),
            Condvar::new(),
        ));
        let shared = Arc::clone(&state);
        let worker = thread::Builder::new()
            .name("bound content polling".into())
            .spawn(move || {
                let (lock, changed) = &*shared;
                // The last full read of a reusable request, the request
                // generation it was read for, and when. Visibility toggles keep
                // it reusable across quick-view hide/reopen, while an explicit
                // set_request bumps request_generation and reads whole.
                let mut kept: Option<(Request, u64, Instant, content::Data)> = None;
                // Whether the profile's home was away, and nothing was answered since.
                let mut away = false;
                loop {
                    let state = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let state = changed
                        .wait_while(state, |state| !state.stopped && !state.active)
                        .unwrap_or_else(|e| e.into_inner());
                    if state.stopped {
                        break;
                    }
                    let (request, generation, request_generation) = (
                        state.request.clone(),
                        state.generation,
                        state.request_generation,
                    );
                    drop(state);
                    let known = kept
                        .as_ref()
                        .filter(|(kept, read_for, at, _)| {
                            *kept == request
                                && *read_for == request_generation
                                && at.elapsed() < READ_WHOLE
                        })
                        .map(|(.., data)| data);
                    let prepared_staging = if matches!(request, Request::Document(_))
                        && connection.document_streams_listed()
                    {
                        staging_dir
                            .as_deref()
                            .filter(|dir| ensure_private_dir(dir).is_ok())
                    } else {
                        None
                    };
                    let read = content::read_knowing(
                        &connection,
                        &request,
                        known,
                        prepared_staging,
                        &|| {
                            lock.lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .wants(generation)
                        },
                    );
                    // Read whole when nothing was known, or when it changed.
                    if request.reusable()
                        && let Ok(data) = &read.result
                        && known.is_none_or(|known| known != data)
                    {
                        kept = Some((
                            request.clone(),
                            request_generation,
                            Instant::now(),
                            data.clone(),
                        ));
                    }
                    let unanswered = matches!(
                        read.result,
                        Err(content::Error::Connection(
                            ProfileError::Unavailable | ProfileError::NotReady
                        ))
                    );
                    let cancelled = matches!(read.result, Err(content::Error::Cancelled));
                    away = read.home_is_away() || (away && (unanswered || cancelled));
                    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if !state.wants(generation) {
                        continue;
                    }
                    let satisfied = request.explicit() && read.result.is_ok();
                    let parked = request.explicit() && !away;
                    state.satisfied = satisfied;
                    #[cfg(test)]
                    {
                        // A newer invalidation already calls for a follow-up.
                        state.remaining =
                            (request_generation == state.request_generation).then_some(every);
                    }
                    state.update = Some(BoundContentUpdate { generation, read });
                    drop(state);
                    wake();
                    let state = lock.lock().unwrap_or_else(|e| e.into_inner());
                    // Predicate waits preserve changes made during the read or
                    // wake callback, and ignore spurious condition-variable wakes.
                    if satisfied {
                        drop(
                            changed
                                .wait_while(state, |state| {
                                    !state.stopped && state.generation == generation
                                })
                                .unwrap_or_else(|e| e.into_inner()),
                        );
                    } else if parked {
                        drop(
                            changed
                                .wait_while(state, |state| state.wants(generation))
                                .unwrap_or_else(|e| e.into_inner()),
                        );
                    } else {
                        let current = |s: &State| {
                            s.wants(generation) && s.request_generation == request_generation
                        };
                        let mut state = state;
                        while current(&state) {
                            state = changed
                                .wait_while(state, |s| current(s) && s.streamed)
                                .unwrap_or_else(|e| e.into_inner());
                            let (waited, _) = changed
                                .wait_timeout_while(state, every, |s| {
                                    #[cfg(test)]
                                    if s.simulated {
                                        return false;
                                    }
                                    current(s) && !s.streamed
                                })
                                .unwrap_or_else(|e| e.into_inner());
                            #[cfg(test)]
                            let waited = changed
                                .wait_while(waited, |s| {
                                    s.simulated
                                        && current(s)
                                        && !s.streamed
                                        && s.remaining != Some(Duration::ZERO)
                                })
                                .unwrap();
                            if !waited.streamed {
                                break;
                            }
                            state = waited;
                        }
                    }
                }
            })?;
        Ok(Self {
            state,
            worker: Some(worker),
        })
    }

    /// Let a simulated clock expire the worker's real polling wait. A tick
    /// stays due until the next read has been published.
    #[cfg(test)]
    pub(crate) fn advance_poll(&self, by: Duration) -> bool {
        let mut state = self.state.0.lock().unwrap();
        if !state.simulated {
            state.simulated = true;
            self.state.1.notify_one();
        }
        if !state.active {
            return true;
        }
        if state.streamed {
            return state.remaining.is_some() && state.update.is_none();
        }
        let Some(left) = state.remaining.as_mut() else {
            return false;
        };
        *left = left.saturating_sub(by);
        if left.is_zero() {
            self.state.1.notify_one();
            return false;
        }
        state.update.is_none()
    }

    /// While a stream supplies invalidations, only the view's safety timer polls.
    pub(crate) fn streamed(&self, connected: bool) {
        let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.streamed != connected {
            state.streamed = connected;
            self.state.1.notify_one();
        }
    }

    /// Read whole, once the current read finishes. A burst cannot starve a
    /// slow read, and its last change cannot be lost during that read.
    pub(crate) fn invalidate(&self) {
        let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        state.request_generation += 1;
        #[cfg(test)]
        {
            state.remaining = None;
        }
        self.state.1.notify_one();
    }

    /// Select or refresh content on this connection, returning its new generation.
    /// Clears even a completed pending result for the previous selection.
    pub fn set_request(&self, request: Request) -> u64 {
        let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(test)]
        {
            state.remaining = None;
        }
        state.request = request;
        state.satisfied = false;
        state.generation += 1;
        state.request_generation += 1;
        state.update = None;
        self.state.1.notify_one();
        state.generation
    }

    /// Pause hidden panes; resume with a fresh read of their existing selection,
    /// except an already-satisfied immutable explicit Document which stays
    /// parked until an explicit [`Self::set_request`] (refresh or navigation).
    pub fn set_active(&self, active: bool) -> u64 {
        let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.active != active {
            state.active = active;
            if !(state.request.explicit() && state.satisfied) {
                state.generation += 1;
                state.update = None;
                self.state.1.notify_one();
            }
        }
        state.generation
    }

    /// Whether the current selection is an explicit request (such as a
    /// Document revision) that has already been satisfied and therefore stays
    /// parked across hide/reveal instead of being re-read by [`Self::set_active`].
    pub fn is_explicit_satisfied(&self) -> bool {
        let state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        state.request.explicit() && state.satisfied
    }

    /// Take the latest result for the current selection. Deferred consumers must
    /// still check the read's identity and generation against their own owner.
    pub fn take_update(&self) -> Option<BoundContentUpdate> {
        self.state
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update
            .take()
    }
}

impl Drop for BoundContentSource {
    fn drop(&mut self) {
        {
            let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
            state.stopped = true;
            state.update = None;
            self.state.1.notify_one();
        }
        // Finish only the bounded in-flight request, not the remaining chain.
        // UI owners must dispose of this handle off the UI thread.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
