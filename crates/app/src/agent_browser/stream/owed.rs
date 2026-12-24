//! The wait for a picture that can be shown. Chrome answers every start of
//! the screencast with a frame, also of a page that stands still, so when none
//! is shown in time the view has an old picture, or none. Why, it does not say.

use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// How long it may take, and how long after a start without one the next is
/// sent. The slowest measured, a PNG of a photo that fills a 2880x1800 page,
/// came in 153 ms (ARCHITECTURE.md).
const WAIT: Duration = Duration::from_secs(5);

/// The wait, over all of a stream's connections.
#[derive(Default)]
pub(super) struct Owed {
    /// Since when it counts; none while no picture is owed.
    since: Option<Instant>,
    /// How many starts were sent, and when the last one was.
    starts: u64,
    last: Option<Instant>,
}

impl Owed {
    /// A start was sent. One under way goes on, or quick starts one after the
    /// other would put its end off for good.
    pub fn started(&mut self, now: Instant) {
        self.starts += 1;
        self.last = Some(now);
        self.since.get_or_insert(now);
    }

    /// The last start sent: the one a frame that comes now is taken to answer.
    pub fn start(&self) -> u64 {
        self.starts
    }

    /// The page shows again, and owes a picture as after a start.
    pub fn shows(&mut self, now: Instant) {
        self.since = Some(now);
    }

    /// While the page is hidden, or a frame waits for a view that is not
    /// painting, the time does not count: it begins again after that.
    pub fn rest(&mut self, now: Instant) {
        self.since = self.since.map(|_| now);
    }

    /// A frame that came after `start` can be shown. If another start was sent
    /// while it was decoded, that one's is still to come.
    pub fn shown(&mut self, start: u64, now: Instant) {
        self.since = self.since.filter(|_| start < self.starts).map(|_| now);
    }

    /// The page can't be reached: nothing is owed until the next start.
    pub fn stop(&mut self) {
        self.since = None;
    }

    /// Whether the picture should have come by `now`.
    pub fn overdue(&self, now: Instant) -> bool {
        self.since
            .is_some_and(|since| now.duration_since(since) >= WAIT)
    }

    /// Whether to start the screencast again: the picture is overdue, and the
    /// last start had its time too. A page that can be drawn again but stands
    /// still sends nothing by itself, only the answer to a start.
    pub fn asks_again(&self, now: Instant) -> bool {
        self.overdue(now)
            && self
                .last
                .is_none_or(|last| now.duration_since(last) >= WAIT)
    }
}
