//! The picture a start of the screencast owes. Chrome answers every start
//! with a frame, also of a page that stands still, so one that does not come
//! means that the view shows an old picture, or none.

use std::time::{Duration, Instant};

/// How long it may take. The slowest measured, a PNG of a photo that fills a
/// 2880x1800 page, came in 153 ms (ARCHITECTURE.md).
const WAIT: Duration = Duration::from_secs(5);

/// When the oldest start that no frame has answered was sent; none while
/// nothing is owed.
#[derive(Clone, Copy, Default)]
pub(super) struct Owed(Option<Instant>);

impl Owed {
    /// The screencast was started at `now`. An older start still counts, or
    /// one after the other would put the end of the wait off for good.
    pub fn start(self, now: Instant) -> Self {
        Self(self.0.or(Some(now)))
    }

    /// Whether the picture should have come by `now`.
    pub fn overdue(self, now: Instant) -> bool {
        self.0
            .is_some_and(|start| now.duration_since(start) >= WAIT)
    }
}
