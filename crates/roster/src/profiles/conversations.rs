//! What the push stream says about conversations.

use serde::Deserialize;

use super::{Connection, Error};
use crate::StreamCancel;

/// What the stream says about conversations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// The stream opened or some changes may have been missed: read any
    /// conversation shown.
    Read,
    /// An entry was added to this conversation, or how far one was delivered
    /// changed. Read markers are not announced.
    Conversation {
        /// Its artifact's kind, as [`crate::conversations::Kind::name`]
        /// writes those the app knows.
        kind: String,
        /// Its artifact.
        artifact_id: String,
    },
}

fn change(kind: &[u8], data: &[u8]) -> Option<Change> {
    #[derive(Deserialize)]
    struct Changed {
        kind: String,
        artifact_id: String,
    }
    Some(match kind {
        b"hello" | b"resync" => Change::Read,
        b"conversations.changed" => {
            serde_json::from_slice::<Changed>(data).map_or(Change::Read, |changed| {
                Change::Conversation {
                    kind: changed.kind,
                    artifact_id: changed.artifact_id,
                }
            })
        }
        _ => return None,
    })
}

impl Connection {
    /// Follow changes to conversations until `cancel` is stopped. An older
    /// service opens the stream too and never says that one changed. A stream
    /// that ends while live is an error. Blocks its caller, which is an I/O
    /// worker of its own.
    pub fn watch_conversations_with_cancel(
        &self,
        cancel: &StreamCancel,
        changed: &mut dyn FnMut(Change),
    ) -> Result<(), Error> {
        self.watch_frames(
            "/api/stream?kinds=conversations.changed,resync",
            cancel,
            &mut |kind, data| {
                if let Some(event) = change(kind, data) {
                    changed(event);
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_names_its_conversation_and_an_unreadable_one_reads_all() {
        let named = br#"{"kind": "document", "artifact_id": "019a7b2c5d107c3e9a412f6b8c0d1e23"}"#;
        assert_eq!(
            change(b"conversations.changed", named),
            Some(Change::Conversation {
                kind: "document".into(),
                artifact_id: "019a7b2c5d107c3e9a412f6b8c0d1e23".into(),
            })
        );
        assert_eq!(change(b"conversations.changed", b"{}"), Some(Change::Read));
        assert_eq!(change(b"hello", b"{}"), Some(Change::Read));
        assert_eq!(change(b"resync", b"{}"), Some(Change::Read));
        assert_eq!(change(b"documents.changed", named), None);
    }
}
