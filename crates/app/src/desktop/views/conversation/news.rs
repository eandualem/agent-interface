//! Core's word that a conversation changed: one stream for each connection,
//! open while any conversation of it is, in any window.

use std::time::Duration;

use agent_interface_roster::{
    StreamCancel,
    profiles::{Connection, conversations::Change},
};
use futures::StreamExt;
use gpui::{App, Context, Entity, Task};

use crate::desktop::connections::{follow_stream, shared_entity};

/// Before a stream that ended is opened again.
const REOPEN: Duration = Duration::from_secs(2);

/// What conversations hear.
pub(super) enum Heard {
    Changed(Change),
    /// The stream ended: until it is open again nothing is said.
    Ended,
}

pub(super) struct News {
    /// Asked each time whether Core says that it announces changes: one started
    /// since may answer otherwise.
    connection: Connection,
    /// Whether the stream is open.
    open: bool,
    /// Whether it announced one since it opened. A joined machine's Core
    /// announces them without having said so.
    announced: bool,
    live: StreamCancel,
    _changes: Task<()>,
}

impl gpui::EventEmitter<Heard> for News {}

impl Drop for News {
    fn drop(&mut self) {
        self.live.stop();
    }
}

impl News {
    pub fn shared(connection: &Connection, cx: &mut App) -> Entity<Self> {
        shared_entity(
            connection.connection_key(),
            |cx| Self::new(connection.clone(), cx),
            cx,
        )
    }

    fn new(connection: Connection, cx: &mut Context<Self>) -> Self {
        let followed = connection.clone();
        let (live, mut heard) = follow_stream(
            "conversation stream",
            "conversation_stream",
            REOPEN,
            move |following, sender| {
                let mut opened = false;
                let ended = followed.watch_conversations_with_cancel(following, &mut |change| {
                    opened = true;
                    let _ = sender.unbounded_send(Heard::Changed(change));
                });
                if opened && following.is_live() {
                    let _ = sender.unbounded_send(Heard::Ended);
                }
                ended
            },
        );
        let changes = cx.spawn(async move |this, cx| {
            while let Some(heard) = heard.next().await {
                if this.update(cx, |news, cx| news.hear(heard, cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            connection,
            open: false,
            announced: false,
            live,
            _changes: changes,
        }
    }

    fn hear(&mut self, heard: Heard, cx: &mut Context<Self>) {
        self.open = !matches!(heard, Heard::Ended);
        self.announced = self.open
            && (self.announced || matches!(heard, Heard::Changed(Change::Conversation { .. })));
        cx.emit(heard);
    }

    #[cfg(test)]
    pub fn opened(&self) -> bool {
        self.open
    }

    /// Whether a change now is sure to be announced.
    pub fn sure(&self) -> bool {
        self.open && (self.connection.conversations_changed_listed() || self.announced)
    }
}
