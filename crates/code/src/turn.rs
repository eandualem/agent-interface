//! When something that was read is to be read again, because it has changed.

use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// The least time between two reads through Git.
const PAUSE: Duration = Duration::from_millis(200);

/// The turns of one kind of read, of which one runs at a time.
///
/// It starts nothing and asks no clock: whoever reads says what happened, and
/// when. A read has seen every change up to the time it began. The default
/// makes no pause between two reads.
#[derive(Debug, Default)]
pub struct Turn {
    pauses: bool,
    /// The newest change.
    changed: Option<Instant>,
    /// The latest beginning of a read that has ended, here or elsewhere.
    seen: Option<Instant>,
    /// When the read that runs began.
    running: Option<Instant>,
    /// The end of the pause.
    rested: Option<Instant>,
}

impl Turn {
    /// For reads that ask Git: after each there is a pause of twice its length,
    /// and of 200 ms at least.
    pub fn with_git() -> Self {
        Self {
            pauses: true,
            ..Self::default()
        }
    }

    /// A change was told at `at`.
    pub fn changed(&mut self, at: Instant) {
        self.changed = self.changed.max(Some(at));
    }

    /// Begin a read at `at`, also when nothing has changed. False if one runs.
    #[must_use]
    pub fn begin(&mut self, at: Instant) -> bool {
        let free = self.running.is_none();
        if free {
            self.running = Some(at);
        }
        free
    }

    /// The read that runs has ended at `at`, whether or not it failed.
    pub fn end(&mut self, at: Instant) {
        let Some(began) = self.running.take() else {
            return;
        };
        self.seen_from(began);
        if self.pauses {
            let taken = at.saturating_duration_since(began);
            self.rested = Some(at + PAUSE.max(taken * 2));
        }
    }

    /// The answer of a read that began elsewhere at `began` is here too.
    pub fn seen_from(&mut self, began: Instant) {
        self.seen = self.seen.max(Some(began));
    }

    /// Whether something has changed that no read has seen. After a read that
    /// failed this says whether another follows or the failure is to be shown.
    pub fn is_behind(&self) -> bool {
        self.changed > self.seen
    }

    /// The time from which the next read is to begin, past or to come. None
    /// while one runs, or if nothing has changed.
    pub fn due(&self) -> Option<Instant> {
        if self.running.is_some() || !self.is_behind() {
            return None;
        }
        self.changed.max(self.rested)
    }
}
