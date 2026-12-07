//! Documents, Sheets and Responses the person pinned, kept beside the settings in
//! `agent-interface/pins.json`. Pins belong to the profile the item came
//! from and change nothing in Agent Backbone.
//!
//! A document's pin follows its stable `document_id`, through every
//! revision, and keeps the metadata of its newest revision as last read, so
//! the list can show it when it is not on the page read. A workbook's pin
//! follows its sheet ID, and a response's its first answer, through every
//! correction: that answer's number and the time it was published, since
//! the service has begun its numbering again within one profile.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    sync::{LazyLock, Mutex},
};

use agent_interface_roster::{profiles::Identity, views::DocumentMetadata};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Deserialize, Serialize)]
struct Pins {
    /// Pinned documents by profile and document ID.
    documents: BTreeMap<String, DocumentMetadata>,
    /// Pinned workbooks by profile and sheet ID.
    sheets: BTreeSet<String>,
    /// Pinned responses by profile and first answer.
    #[serde(default)]
    responses: BTreeSet<String>,
}

static PINS: LazyLock<Mutex<Pins>> = LazyLock::new(|| {
    let read = crate::desktop::settings::path()
        .and_then(|path| std::fs::read(path.with_file_name("pins.json")).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    Mutex::new(read.unwrap_or_default())
});

fn lock() -> std::sync::MutexGuard<'static, Pins> {
    PINS.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn save() {
    static WRITE: Mutex<()> = Mutex::new(());
    super::seen::save_beside_settings("pins.json", &WRITE, || {
        let snapshot = lock().clone();
        serde_json::to_vec(&snapshot)
    });
}

/// Told when a pin is added or removed, so the lists that show pins,
/// observing this, redraw at once.
#[derive(Default)]
pub(super) struct Pinned;
impl gpui::Global for Pinned {}

fn changed(cx: &mut gpui::App) {
    cx.default_global::<Pinned>();
    save();
}

fn key(origin: &Identity, id: &str) -> String {
    format!("{}|{id}", super::seen::origin_key(origin))
}

impl Pins {
    #[cfg(test)]
    fn document(&self, origin: &Identity, document_id: &str) -> bool {
        self.documents.contains_key(&key(origin, document_id))
    }

    fn documents(&self, origin: &Identity) -> Vec<DocumentMetadata> {
        let prefix = key(origin, "");
        self.documents
            .range(prefix.clone()..)
            .take_while(|(key, _)| key.starts_with(&prefix))
            .map(|(_, metadata)| metadata.clone())
            .collect()
    }

    /// Pin `metadata`'s document, or unpin it; whether it is now pinned.
    fn toggle_document(&mut self, origin: &Identity, metadata: &DocumentMetadata) -> bool {
        let key = key(origin, &metadata.document_id);
        if self.documents.remove(&key).is_some() {
            return false;
        }
        self.documents.insert(key, metadata.clone());
        true
    }

    /// Keep `metadata` as the newest read of its document, if it is pinned;
    /// whether that changed what is kept. Metadata from the history alone,
    /// not `full`, replaces only an older revision; for the revision kept
    /// it brings only the author names up to date.
    fn keep_document(
        &mut self,
        origin: &Identity,
        metadata: &DocumentMetadata,
        full: bool,
    ) -> bool {
        let Some(kept) = self.documents.get_mut(&key(origin, &metadata.document_id)) else {
            return false;
        };
        if kept.id > metadata.id || kept == metadata {
            return false;
        }
        if kept.id < metadata.id || full {
            *kept = metadata.clone();
        } else {
            kept.author_name = metadata.author_name.clone();
            kept.agent_name = metadata.agent_name.clone();
        }
        true
    }

    #[cfg(test)]
    fn sheet(&self, origin: &Identity, sheet_id: &str) -> bool {
        self.sheets.contains(&key(origin, sheet_id))
    }

    /// Pin a workbook, or unpin it; whether it is now pinned.
    fn toggle_sheet(&mut self, origin: &Identity, sheet_id: &str) -> bool {
        let key = key(origin, sheet_id);
        if self.sheets.remove(&key) {
            return false;
        }
        self.sheets.insert(key);
        true
    }
}

/// Scoped batch lookup against [`Pins`] for one precomputed profile origin key.
pub(super) struct Lookup<'a> {
    pins: &'a Pins,
    origin: &'a str,
    key: String,
}

impl<'a> Lookup<'a> {
    fn new(pins: &'a Pins, origin: &'a str) -> Self {
        Self {
            pins,
            origin,
            key: String::with_capacity(origin.len() + 64),
        }
    }

    fn fill_key(&mut self, id: impl std::fmt::Display) {
        self.key.clear();
        let _ = write!(&mut self.key, "{}|{id}", self.origin);
    }

    /// Whether the document `document_id` is pinned under this origin.
    pub(super) fn document(&mut self, document_id: &str) -> bool {
        self.fill_key(document_id);
        self.pins.documents.contains_key(&self.key)
    }

    /// Whether the workbook `sheet_id` is pinned under this origin.
    pub(super) fn sheet(&mut self, sheet_id: impl std::fmt::Display) -> bool {
        self.fill_key(sheet_id);
        self.pins.sheets.contains(&self.key)
    }

    /// Whether the response whose first answer is `first` is pinned.
    pub(super) fn response(&mut self, first: &str) -> bool {
        self.fill_key(first);
        self.pins.responses.contains(&self.key)
    }
}

/// Whether a document is pinned, by the key its pin is kept under: its
/// profile's origin key, a bar, and its document ID.
pub(super) fn holds_document(key: &str) -> bool {
    lock().documents.contains_key(key)
}

/// Run a short batch of pin lookups under one lock of [`Pins`].
pub(super) fn lookup<R>(origin_key: &str, f: impl FnOnce(&mut Lookup<'_>) -> R) -> R {
    let guard = lock();
    let mut lookup = Lookup::new(&guard, origin_key);
    f(&mut lookup)
}

/// The pinned documents from `origin`, as last read.
pub(super) fn documents(origin: &Identity) -> Vec<DocumentMetadata> {
    lock().documents(origin)
}

/// Pin or unpin `metadata`'s document.
pub(super) fn toggle_document(origin: &Identity, metadata: &DocumentMetadata, cx: &mut gpui::App) {
    lock().toggle_document(origin, metadata);
    changed(cx);
}

/// Keep `metadata` as the newest read of its document, if it is pinned;
/// `full` when it is from a list or the revision itself, not the history.
pub(super) fn keep_document(origin: &Identity, metadata: &DocumentMetadata, full: bool) {
    if lock().keep_document(origin, metadata, full) {
        save();
    }
}

/// Drop the pin of a document Backbone no longer has.
pub(super) fn forget_document(origin: &Identity, document_id: &str, cx: &mut gpui::App) {
    if lock().documents.remove(&key(origin, document_id)).is_some() {
        changed(cx);
    }
}

/// Pin or unpin the response whose first answer is `first`.
pub(super) fn toggle_response(origin: &Identity, first: &str, cx: &mut gpui::App) {
    toggle_response_in(&mut lock(), origin, first);
    changed(cx);
}

fn toggle_response_in(pins: &mut Pins, origin: &Identity, first: &str) -> bool {
    let key = key(origin, first);
    if pins.responses.remove(&key) {
        return false;
    }
    pins.responses.insert(key);
    true
}

/// The numbers of the responses `origin_key` pinned by number alone.
pub(super) fn numbered_responses(origin_key: &str) -> Vec<u64> {
    super::response_marks::numbered(&lock().responses, origin_key)
}

/// Give each pin `origin_key` keeps by number alone to the chain of that
/// number among `chains`, each with the time its first answer was published.
pub(super) fn adopt_responses(origin_key: &str, chains: &[(&str, &str)], cx: &mut gpui::App) {
    if super::response_marks::adopt(&mut lock().responses, origin_key, chains) {
        changed(cx);
    }
}

/// Drop every pin `origin_key` keeps for a response by number alone.
pub(super) fn forget_numbered_responses(origin_key: &str, cx: &mut gpui::App) {
    if super::response_marks::forget(&mut lock().responses, origin_key) {
        changed(cx);
    }
}

/// Pin or unpin a workbook.
pub(super) fn toggle_sheet(origin: &Identity, sheet_id: &str, cx: &mut gpui::App) {
    lock().toggle_sheet(origin, sheet_id);
    changed(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(profile: &str) -> Identity {
        Identity {
            profile_id: profile.into(),
            installation_id: "i".into(),
            lifecycle_id: "l".into(),
        }
    }

    fn metadata(id: u64, document_id: &str) -> DocumentMetadata {
        DocumentMetadata {
            id,
            document_id: document_id.into(),
            author_id: "b".repeat(32),
            author_name: "worker".into(),
            agent_name: Some("worker".into()),
            title: "Tracker".into(),
            created_at: "2026-11-28T10:00:00Z".into(),
            content_bytes: 2,
            content_sha256: "0".repeat(64),
            supersedes_id: None,
            superseded_by: None,
            summary: None,
            origin: None,
        }
    }

    #[test]
    fn pins_belong_to_one_profile_and_survive_a_restart() {
        let (a, b) = (origin("a"), origin("b"));
        let mut pins = Pins::default();
        assert!(pins.toggle_document(&a, &metadata(7, &"d".repeat(32))));
        assert!(pins.toggle_sheet(&a, "sheet-1"));
        assert!(pins.document(&a, &"d".repeat(32)) && pins.sheet(&a, "sheet-1"));
        assert!(!pins.document(&b, &"d".repeat(32)) && !pins.sheet(&b, "sheet-1"));
        // A newer revision of a pinned document is kept; an older one is not.
        assert!(pins.keep_document(&a, &metadata(9, &"d".repeat(32)), true));
        assert!(!pins.keep_document(&a, &metadata(8, &"d".repeat(32)), true));
        assert!(!pins.keep_document(&a, &metadata(9, &"e".repeat(32)), true));
        // The history's view of the revision kept changes only its names.
        let mut late = metadata(9, &"d".repeat(32));
        late.title = "Older title".into();
        late.agent_name = Some("renamed".into());
        assert!(pins.keep_document(&a, &late, false));
        let kept = &pins.documents(&a)[0];
        assert_eq!(
            (kept.title.as_str(), kept.agent_name.as_deref()),
            ("Tracker", Some("renamed"))
        );
        late.agent_name = Some("worker".into());
        assert!(pins.keep_document(&a, &late, false));
        let restored: Pins = serde_json::from_slice(&serde_json::to_vec(&pins).unwrap()).unwrap();
        assert_eq!(restored.documents(&a), vec![metadata(9, &"d".repeat(32))]);
        assert!(restored.documents(&b).is_empty());
        assert!(restored.sheet(&a, "sheet-1"));
        let a_key = super::super::seen::origin_key(&a);
        let b_key = super::super::seen::origin_key(&b);
        let mut a_lookup = Lookup::new(&restored, &a_key);
        assert!(a_lookup.document(&"d".repeat(32)));
        assert!(!a_lookup.document(&"e".repeat(32)));
        assert!(a_lookup.sheet("sheet-1"));
        assert!(!a_lookup.sheet("sheet-2"));
        let mut b_lookup = Lookup::new(&restored, &b_key);
        assert!(!b_lookup.document(&"d".repeat(32)));
        assert!(!b_lookup.sheet("sheet-1"));
        // Unpinning removes it.
        assert!(!pins.toggle_document(&a, &metadata(9, &"d".repeat(32))));
        assert!(pins.documents(&a).is_empty());
    }
}
