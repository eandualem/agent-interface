//! Changes to record lists and to the targets of links in plans.

use super::{Connection, Error};
use crate::StreamCancel;

/// An invalidation, even when the event carries the same revision as before.
/// A missing target ID means that the change could not be narrowed down.
#[derive(Clone, Debug)]
pub enum ListChange {
    /// The stream opened.
    Hello,
    /// Core skipped events.
    Resync,
    /// A document was published or corrected.
    Documents(Option<String>),
    /// A workbook changed.
    Sheets,
    /// A new answer, possibly correcting one in another chain.
    Responses,
    /// A decision changed, including its delivery or outcome.
    Decisions(Option<String>),
    /// A plan or one of its dependencies changed.
    Plans,
    /// A video linked from a plan changed.
    Videos(Option<String>),
}

impl Connection {
    /// Follow the record lists on this binding until cancelled or disconnected.
    pub fn watch_lists(
        &self,
        cancel: &StreamCancel,
        mut changed: impl FnMut(ListChange),
    ) -> Result<(), Error> {
        const PATH: &str = "/api/stream?kinds=documents.changed,sheets.changed,responses.changed,decisions.changed,plans.changed,videos.changed,resync";
        self.watch_frames(PATH, cancel, &mut |kind, data| {
            let id = |key: &str| {
                let body = serde_json::from_slice::<serde_json::Value>(data).ok()?;
                Some(body.get(key)?.as_str()?.to_owned())
            };
            changed(match kind {
                b"hello" => ListChange::Hello,
                b"resync" => ListChange::Resync,
                b"documents.changed" => ListChange::Documents(id("document_id")),
                b"sheets.changed" => ListChange::Sheets,
                b"responses.changed" => ListChange::Responses,
                b"decisions.changed" => ListChange::Decisions(id("decision_id")),
                b"plans.changed" => ListChange::Plans,
                b"videos.changed" => ListChange::Videos(id("video_id")),
                _ => return,
            });
        })
    }
}
