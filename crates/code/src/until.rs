//! Shared deadline and cancellation token for bounded background reads.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// When work stops: at its deadline, or as soon as it is cancelled.
#[derive(Clone, Debug)]
pub struct Until {
    at: Instant,
    cancelled: Arc<AtomicBool>,
}

impl Until {
    /// Until `at`, unless cancelled first.
    pub fn new(at: Instant) -> Self {
        Self {
            at,
            cancelled: Default::default(),
        }
    }

    /// Until `at`, sharing `cancelled` with an enclosing page or worker scope.
    pub fn with_cancel(at: Instant, cancelled: Arc<AtomicBool>) -> Self {
        Self { at, cancelled }
    }

    /// Same cancellation flag with a new deadline `wait` from now.
    pub fn renewed(&self, wait: Duration) -> Self {
        Self {
            at: Instant::now() + wait,
            cancelled: Arc::clone(&self.cancelled),
        }
    }

    /// Stop the work, and all work bounded by a clone, at its next check.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether this scope was explicitly cancelled (distinct from timing out).
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Whether the work must stop now.
    pub fn passed(&self) -> bool {
        self.is_cancelled() || Instant::now() >= self.at
    }

    /// The deadline.
    pub fn at(&self) -> Instant {
        self.at
    }
}
