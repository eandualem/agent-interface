//! Documents and Sheets the person pinned, kept beside the settings in
//! `agent-interface/pins.json`. Pins belong to the profile the item came
//! from and change nothing in Agent Backbone.
//!
//! A document's pin follows its stable `document_id`, through every
//! revision, and keeps the metadata of its newest revision as last read, so
//! the list can show it when it is not on the page read. A workbook's pin
//! follows its sheet ID.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{LazyLock, Mutex},
};

use agent_interface_roster::{profiles::Identity, views::DocumentMetadata};
use serde::{Deserialize, Serialize};

#[derive(Default, Deserialize, Serialize)]
struct Pins {
    /// Pinned documents by profile and document ID.
    documents: BTreeMap<String, DocumentMetadata>,
    /// Pinned workbooks by profile and sheet ID.
    sheets: BTreeSet<String>,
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
    super::seen::save_beside_settings("pins.json", &WRITE, || serde_json::to_vec(&*lock()));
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
    /// whether that changed what is kept.
    fn keep_document(&mut self, origin: &Identity, metadata: &DocumentMetadata) -> bool {
        match self.documents.get_mut(&key(origin, &metadata.document_id)) {
            Some(kept) if kept != metadata && kept.id <= metadata.id => {
                *kept = metadata.clone();
                true
            }
            _ => false,
        }
    }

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

    /// Drop the pins of `origin`'s workbooks not in `existing`; whether any were.
    fn retain_sheets<'a>(
        &mut self,
        origin: &Identity,
        existing: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        let prefix = key(origin, "");
        let existing: BTreeSet<String> = existing.into_iter().map(|id| key(origin, id)).collect();
        let before = self.sheets.len();
        self.sheets
            .retain(|key| !key.starts_with(&prefix) || existing.contains(key));
        self.sheets.len() != before
    }
}

/// Whether the document `document_id` from `origin` is pinned.
pub(super) fn document(origin: &Identity, document_id: &str) -> bool {
    lock().document(origin, document_id)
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

/// Keep `metadata` as the newest read of its document, if it is pinned.
pub(super) fn keep_document(origin: &Identity, metadata: &DocumentMetadata) {
    if lock().keep_document(origin, metadata) {
        save();
    }
}

/// Drop the pin of a document Backbone no longer has.
pub(super) fn forget_document(origin: &Identity, document_id: &str, cx: &mut gpui::App) {
    if lock().documents.remove(&key(origin, document_id)).is_some() {
        changed(cx);
    }
}

/// Whether the workbook `sheet_id` from `origin` is pinned.
pub(super) fn sheet(origin: &Identity, sheet_id: &str) -> bool {
    lock().sheet(origin, sheet_id)
}

/// Pin or unpin a workbook.
pub(super) fn toggle_sheet(origin: &Identity, sheet_id: &str, cx: &mut gpui::App) {
    lock().toggle_sheet(origin, sheet_id);
    changed(cx);
}

/// Drop the pins of `origin`'s workbooks that a full shelf read no longer has.
pub(super) fn retain_sheets<'a>(
    origin: &Identity,
    existing: impl IntoIterator<Item = &'a str>,
    cx: &mut gpui::App,
) {
    if lock().retain_sheets(origin, existing) {
        changed(cx);
    }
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
        assert!(pins.keep_document(&a, &metadata(9, &"d".repeat(32))));
        assert!(!pins.keep_document(&a, &metadata(8, &"d".repeat(32))));
        assert!(!pins.keep_document(&a, &metadata(9, &"e".repeat(32))));
        let restored: Pins = serde_json::from_slice(&serde_json::to_vec(&pins).unwrap()).unwrap();
        assert_eq!(restored.documents(&a), vec![metadata(9, &"d".repeat(32))]);
        assert!(restored.documents(&b).is_empty());
        assert!(restored.sheet(&a, "sheet-1"));
        // Unpinning removes it.
        assert!(!pins.toggle_document(&a, &metadata(9, &"d".repeat(32))));
        assert!(pins.documents(&a).is_empty());
    }

    #[test]
    fn a_workbook_no_longer_on_the_shelf_loses_its_pin() {
        let (a, b) = (origin("a"), origin("b"));
        let mut pins = Pins::default();
        pins.toggle_sheet(&a, "kept");
        pins.toggle_sheet(&a, "gone");
        pins.toggle_sheet(&b, "gone");
        assert!(pins.retain_sheets(&a, ["kept", "other"]));
        assert!(pins.sheet(&a, "kept") && !pins.sheet(&a, "gone"));
        // Another profile's pins are not its shelf's to drop.
        assert!(pins.sheet(&b, "gone"));
        assert!(!pins.retain_sheets(&a, ["kept"]));
    }
}
