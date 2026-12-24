//! What the push stream says about videos.

use super::{Connection, Error};
use crate::StreamCancel;

impl Connection {
    /// Follow videos until `cancel` is stopped: `changed` is called when one
    /// was published or corrected, and when the stream opened or lost some of
    /// that. Whoever shows videos reads them again, so it is not told which.
    /// An older service refuses the stream or never says that one changed. A
    /// stream that ends while live is an error. Blocks its caller, which is
    /// an I/O worker of its own.
    pub fn watch_videos_with_cancel(
        &self,
        cancel: &StreamCancel,
        changed: &mut dyn FnMut(),
    ) -> Result<(), Error> {
        self.watch_frames(
            "/api/stream?kinds=videos.changed,resync",
            cancel,
            &mut |kind, _| {
                // A comment that keeps the stream alive comes as a frame too.
                if matches!(kind, b"hello" | b"resync" | b"videos.changed") {
                    changed();
                }
            },
        )
    }
}
