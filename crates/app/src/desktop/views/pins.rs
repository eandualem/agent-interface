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

static PINS: LazyLock<Mutex<Pins>> =
    LazyLock::new(|| Mutex::new(super::seen::load_beside_settings("pins.json")));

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

    fn identity(profile_id: &str) -> Identity {
        Identity {
            profile_id: profile_id.into(),
            installation_id: "inst-1".into(),
            lifecycle_id: "life-1".into(),
        }
    }

    fn doc(id: u64, doc_id: &str, title: &str, author: &str) -> DocumentMetadata {
        DocumentMetadata {
            id,
            document_id: doc_id.into(),
            author_id: "author-1".into(),
            author_name: author.into(),
            agent_name: Some(author.into()),
            title: title.into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            content_bytes: 12,
            content_sha256: "0".repeat(64),
            supersedes_id: None,
            superseded_by: None,
            summary: None,
            origin: None,
        }
    }

    #[test]
    fn pins_scope_by_profile_follow_document_revisions_and_adopt_numbered_responses() {
        let mut pins = Pins::default();
        let prof_a = identity("prof-a");
        let prof_b = identity("prof-b");

        let rev1 = doc(10, "doc-1", "Spec v1", "alice");
        assert!(pins.toggle_document(&prof_a, &rev1));
        assert_eq!(pins.documents(&prof_a).len(), 1);
        assert!(pins.documents(&prof_b).is_empty());

        // Older revision is ignored.
        let older = doc(9, "doc-1", "Spec v0", "alice");
        assert!(!pins.keep_document(&prof_a, &older, true));
        assert_eq!(pins.documents(&prof_a)[0].id, 10);

        // Same revision with full=false updates only author names, leaving title intact.
        let history_same = doc(10, "doc-1", "Ignored Title", "alice-renamed");
        assert!(pins.keep_document(&prof_a, &history_same, false));
        let kept = &pins.documents(&prof_a)[0];
        assert_eq!(kept.title, "Spec v1");
        assert_eq!(kept.author_name, "alice-renamed");
        assert_eq!(kept.agent_name.as_deref(), Some("alice-renamed"));

        // Newer revision replaces metadata even when full=false.
        let rev2 = doc(11, "doc-1", "Spec v2", "alice-renamed");
        assert!(pins.keep_document(&prof_a, &rev2, false));
        assert_eq!(pins.documents(&prof_a)[0].title, "Spec v2");
        assert_eq!(pins.documents(&prof_a)[0].id, 11);

        // Unpinned document is never added by keep_document.
        assert!(!pins.keep_document(&prof_b, &rev2, true));

        // Sheets, responses, and Lookup stay scoped to the profile origin.
        assert!(pins.toggle_sheet(&prof_a, "sheet-7"));
        assert!(toggle_response_in(&mut pins, &prof_a, "42"));
        assert!(toggle_response_in(&mut pins, &prof_a, "99"));
        assert!(toggle_response_in(&mut pins, &prof_b, "42"));

        let origin_a = super::super::seen::origin_key(&prof_a);
        let origin_b = super::super::seen::origin_key(&prof_b);
        {
            let mut look = Lookup::new(&pins, &origin_a);
            assert!(look.document("doc-1"));
            assert!(look.sheet("sheet-7"));
            assert!(look.response("42"));
            assert!(!look.sheet("sheet-other"));
        }
        {
            let mut look = Lookup::new(&pins, &origin_b);
            assert!(!look.document("doc-1"));
            assert!(!look.sheet("sheet-7"));
            assert!(look.response("42"));
        }

        // Numbered response adoption rewrites only matched chains for that origin, and forget drops remaining numbered ones.
        assert_eq!(
            super::super::response_marks::numbered(&pins.responses, &origin_a),
            vec![42, 99]
        );
        assert!(super::super::response_marks::adopt(
            &mut pins.responses,
            &origin_a,
            &[("42", "2026-01-01T00:00:00Z")],
        ));
        {
            let mut look = Lookup::new(&pins, &origin_a);
            assert!(!look.response("42"));
            assert!(look.response("42@2026-01-01T00:00:00Z"));
            assert!(look.response("99"));
        }
        assert!(super::super::response_marks::forget(
            &mut pins.responses,
            &origin_a
        ));
        assert!(super::super::response_marks::numbered(&pins.responses, &origin_a).is_empty());
        // Profile B's numbered response 42 is untouched.
        assert_eq!(
            super::super::response_marks::numbered(&pins.responses, &origin_b),
            vec![42]
        );
    }
}
