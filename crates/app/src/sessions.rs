//! Read-only source-session polling, independent of the product interface.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use agent_interface_roster::profiles::{Connection, Error as ProfileError, Identity};
use agent_interface_tmux::discovery::read_sessions;

pub use crate::library::location::source_socket;

/// A complete replacement for the source's previous availability.
#[derive(Debug)]
pub struct Observation {
    /// Captured profile origin, absent only for a workspace without a profile.
    pub identity: Option<Identity>,
    /// Typed profile verification failure; failed observations contain no sessions.
    #[cfg_attr(not(test), expect(dead_code, reason = "only the tests read it"))]
    pub profile_error: Option<ProfileError>,
    /// Exact names from the latest successful query; empty on failure.
    pub sessions: Vec<String>,
    /// None for a successful query, including an absent server.
    pub error: Option<String>,
}

fn profile_message(error: ProfileError) -> &'static str {
    match error {
        ProfileError::Unavailable => {
            "Agent Interface Core is not answering. This profile’s terminals are hidden while the app retries automatically."
        }
        ProfileError::BindingMismatch => {
            "The profile or machine has changed. Check this profile in Settings → Profiles."
        }
        _ => {
            "The app couldn’t verify which terminals to list. Check this profile in Settings → Profiles."
        }
    }
}

enum Source {
    Standalone(PathBuf),
    Bound(Connection),
}
impl Source {
    fn observe(&self, live: &dyn Fn() -> bool) -> Option<Observation> {
        if !live() {
            return None;
        }
        let identity = match self {
            Self::Standalone(_) => None,
            Self::Bound(connection) => Some(connection.identity().clone()),
        };
        let refused = |error| Observation {
            identity: identity.clone(),
            profile_error: Some(error),
            sessions: Vec::new(),
            error: Some(profile_message(error).into()),
        };
        let socket = match self {
            Self::Standalone(socket) => socket.as_path(),
            Self::Bound(connection) => {
                if let Err(error) = connection.verify() {
                    return live().then(|| refused(error));
                }
                connection.tmux_socket()
            }
        };
        if !live() {
            return None;
        }
        let result = read_sessions(socket);
        if !live() {
            return None;
        }
        if let Self::Bound(connection) = self {
            // Reject data if the provider changed while the tmux query ran.
            if let Err(error) = connection.verify() {
                return live().then(|| refused(error));
            }
        }
        if !live() {
            return None;
        }
        Some(match result {
            Ok(sessions) => Observation {
                identity,
                profile_error: None,
                sessions,
                error: None,
            },
            Err(error) => Observation {
                identity,
                profile_error: None,
                sessions: Vec::new(),
                error: Some(error.to_string()),
            },
        })
    }
}

/// One explicit source socket polled on a dedicated worker.
///
/// Only discovery establishes availability. Saved references or future metadata
/// overlays must not turn a failed query into an online claim. Updates coalesce
/// into one slot, including failures replacing unread successes.
pub struct SessionSource {
    state: Arc<Mutex<PollState>>,
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
}

struct PollState {
    active: bool,
    generation: u64,
    update: Option<Observation>,
}

impl SessionSource {
    /// Query immediately on the worker, then every five seconds. The caller
    /// resolves `socket` first. No default-server lookup or attachment occurs.
    /// `wake` runs on the worker after each complete observation is published.
    pub fn start(socket: PathBuf, wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        Self::start_source(Source::Standalone(socket), wake)
    }

    /// Poll only the captured profile's authenticated tmux socket. Verify the
    /// full binding before and after each query; never resolve a fallback source.
    /// This is read-only and never starts a server or attaches a client.
    pub fn start_bound(
        connection: Connection,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        Self::start_source(Source::Bound(connection), wake)
    }

    fn start_source(source: Source, wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        let state = Arc::new(Mutex::new(PollState {
            active: true,
            generation: 0,
            update: None,
        }));
        let pending = Arc::clone(&state);
        let (stop, stopped) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("session discovery".into())
            .spawn(move || {
                loop {
                    loop {
                        match stopped.try_recv() {
                            Ok(()) => {}
                            Err(mpsc::TryRecvError::Empty) => break,
                            Err(mpsc::TryRecvError::Disconnected) => return,
                        }
                    }
                    let (active, generation) = {
                        let state = pending.lock().unwrap_or_else(|e| e.into_inner());
                        (state.active, state.generation)
                    };
                    if !active {
                        if stopped.recv().is_err() {
                            break;
                        }
                        continue;
                    }
                    let live = || {
                        let state = pending.lock().unwrap_or_else(|error| error.into_inner());
                        state.active && state.generation == generation
                    };
                    let Some(observation) = source.observe(&live) else {
                        continue;
                    };
                    let published = {
                        let mut state = pending.lock().unwrap_or_else(|e| e.into_inner());
                        if state.active && state.generation == generation {
                            state.update = Some(observation);
                            true
                        } else {
                            false
                        }
                    };
                    if published {
                        wake();
                    }
                    let next = Instant::now() + Duration::from_secs(5);
                    loop {
                        match stopped.recv_timeout(next.saturating_duration_since(Instant::now())) {
                            Err(mpsc::RecvTimeoutError::Timeout) => break,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                            // A message for a change this observation already saw is stale.
                            Ok(()) if !live() => break,
                            Ok(()) => {}
                        }
                    }
                }
            })?;
        Ok(Self {
            state,
            stop,
            worker: Some(worker),
        })
    }

    /// Pause discovery while hidden. Discard pending observations and refresh
    /// immediately on reveal; a read begun before the change cannot publish.
    pub fn set_active(&self, active: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active != active {
            state.active = active;
            state.generation = state.generation.wrapping_add(1);
            state.update = None;
            let _ = self.stop.send(());
        }
    }

    /// Take the newest complete observation. Replace previous availability even
    /// when it carries an error; old names are not evidence of live sessions.
    pub fn take_update(&self) -> Option<Observation> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update
            .take()
    }
}

impl Drop for SessionSource {
    fn drop(&mut self) {
        self.set_active(false);
        let (stop, _) = mpsc::channel();
        drop(std::mem::replace(&mut self.stop, stop));
        if let Some(worker) = self.worker.take() {
            // A query is bounded; bound mode also waits for its current identity probe. No child or
            // polling thread outlives this handle after the join completes.
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
#[path = "sessions/bound_tests.rs"]
mod bound_tests;
