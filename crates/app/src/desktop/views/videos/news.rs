//! Core's word that a video was published or corrected: one stream for each
//! connection, open while a list of its videos or an open one is on screen, in any window.

use std::time::Duration;

use agent_interface_roster::{StreamCancel, profiles::Connection};
use futures::StreamExt;
use gpui::{App, Context, Entity, Task};

use crate::desktop::connections::{follow_stream, shared_entity};

/// Before a stream that ended is opened again.
const REOPEN: Duration = Duration::from_secs(2);

/// Notifies those who observe it whenever videos are to be read again.
pub(super) struct News {
    pub(super) live: StreamCancel,
    _changes: Task<()>,
}

impl Drop for News {
    fn drop(&mut self) {
        self.live.stop();
    }
}

impl News {
    pub(super) fn shared(connection: &Connection, cx: &mut App) -> Entity<Self> {
        shared_entity(
            connection.connection_key(),
            |cx| Self::new(connection.clone(), cx),
            cx,
        )
    }

    fn new(connection: Connection, cx: &mut Context<Self>) -> Self {
        let (live, mut heard) = follow_stream(
            "videos stream",
            "videos_stream",
            REOPEN,
            move |following, sender| {
                connection.watch_videos_with_cancel(following, &mut || {
                    let _ = sender.unbounded_send(());
                })
            },
        );
        let changes = cx.spawn(async move |this, cx| {
            while heard.next().await.is_some() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        Self {
            live,
            _changes: changes,
        }
    }
}
