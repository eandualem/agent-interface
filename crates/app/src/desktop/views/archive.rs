//! Documents, Sheets and Responses the person archived, kept beside the pins in
//! `agent-interface/archive.json`. An archived item leaves its list until it
//! is restored; nothing in Agent Backbone changes, and nothing is ever
//! archived because of its age.
//!
//! A document's archive follows its stable `document_id`, through every
//! revision; a workbook's follows its sheet ID; a response's follows its
//! first answer, by number and time published, through every correction.
//! Each belongs to the profile the item came from.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    sync::{LazyLock, Mutex},
};

use agent_interface_roster::{profiles::Identity, views::DocumentMetadata};
use serde::{Deserialize, Serialize};

/// What a list holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Document,
    Sheet,
    Response,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Archive {
    /// Archived documents by profile and document ID.
    documents: BTreeSet<String>,
    /// Archived workbooks by profile and sheet ID.
    sheets: BTreeSet<String>,
    /// Archived responses by profile and first answer.
    #[serde(default)]
    responses: BTreeSet<String>,
    /// Each archived document as it was when archived, by the same key, so
    /// it can still be listed and restored once it is older than the newest
    /// documents the list reads.
    #[serde(default)]
    kept: BTreeMap<String, DocumentMetadata>,
}

impl Archive {
    fn set(&mut self, kind: Kind) -> &mut BTreeSet<String> {
        match kind {
            Kind::Document => &mut self.documents,
            Kind::Sheet => &mut self.sheets,
            Kind::Response => &mut self.responses,
        }
    }

    /// Archive or restore one item; whether that changed anything.
    fn put(&mut self, kind: Kind, key: String, archived: bool) -> bool {
        if !archived {
            self.kept.remove(&key);
        }
        let set = self.set(kind);
        if archived {
            set.insert(key)
        } else {
            set.remove(&key)
        }
    }
}

static ARCHIVE: LazyLock<Mutex<Archive>> = LazyLock::new(|| {
    let read = crate::desktop::settings::path()
        .and_then(|path| std::fs::read(path.with_file_name("archive.json")).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    Mutex::new(read.unwrap_or_default())
});

fn lock() -> std::sync::MutexGuard<'static, Archive> {
    ARCHIVE.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn save() {
    static WRITE: Mutex<()> = Mutex::new(());
    super::seen::save_beside_settings("archive.json", &WRITE, || {
        let snapshot = lock().clone();
        serde_json::to_vec(&snapshot)
    });
}

/// Told when something is archived or restored, so the lists, observing
/// this, redraw at once.
#[derive(Default)]
pub(super) struct Archived;
impl gpui::Global for Archived {}

fn key(origin: &Identity, id: &str) -> String {
    format!("{}|{id}", super::seen::origin_key(origin))
}

/// Archive (`true`) or restore (`false`) one document, workbook or response.
pub(super) fn set(origin: &Identity, kind: Kind, id: &str, archived: bool, cx: &mut gpui::App) {
    if lock().put(kind, key(origin, id), archived) {
        cx.default_global::<Archived>();
        save();
    }
}

/// The numbers of the responses `origin_key` archived by number alone.
pub(super) fn numbered_responses(origin_key: &str) -> Vec<u64> {
    super::response_marks::numbered(&lock().responses, origin_key)
}

/// Give each archive `origin_key` keeps by number alone to the chain of that
/// number among `chains`, each with the time its first answer was published.
pub(super) fn adopt_responses(origin_key: &str, chains: &[(&str, &str)], cx: &mut gpui::App) {
    if super::response_marks::adopt(&mut lock().responses, origin_key, chains) {
        cx.default_global::<Archived>();
        save();
    }
}

/// Drop every archive `origin_key` keeps for a response by number alone.
pub(super) fn forget_numbered_responses(origin_key: &str, cx: &mut gpui::App) {
    if super::response_marks::forget(&mut lock().responses, origin_key) {
        cx.default_global::<Archived>();
        save();
    }
}

/// Archive one document at once, keeping it as it is now.
pub(super) fn archive_document(origin: &Identity, metadata: &DocumentMetadata, cx: &mut gpui::App) {
    let key = key(origin, &metadata.document_id);
    let changed = {
        let mut archive = lock();
        archive.kept.insert(key.clone(), metadata.clone());
        archive.put(Kind::Document, key, true)
    };
    if changed {
        cx.default_global::<Archived>();
    }
    save();
}

/// The archived documents of one profile, as each was when archived.
pub(super) fn kept_documents(origin_key: &str) -> Vec<DocumentMetadata> {
    let prefix = format!("{origin_key}|");
    lock()
        .kept
        .iter()
        .filter(|(key, _)| key.starts_with(&prefix))
        .map(|(_, metadata)| metadata.clone())
        .collect()
}

/// Scoped batch lookup for one precomputed profile origin key.
pub(super) struct Lookup<'a> {
    archive: &'a Archive,
    origin: &'a str,
    key: String,
}

impl Lookup<'_> {
    /// Whether this document or workbook is archived.
    pub(super) fn has(&mut self, kind: Kind, id: impl std::fmt::Display) -> bool {
        self.key.clear();
        let _ = write!(&mut self.key, "{}|{id}", self.origin);
        match kind {
            Kind::Document => self.archive.documents.contains(&self.key),
            Kind::Sheet => self.archive.sheets.contains(&self.key),
            Kind::Response => self.archive.responses.contains(&self.key),
        }
    }
}

/// Run a short batch of lookups under one lock.
pub(super) fn lookup<R>(origin_key: &str, f: impl FnOnce(&mut Lookup<'_>) -> R) -> R {
    let guard = lock();
    let mut lookup = Lookup {
        archive: &guard,
        origin: origin_key,
        key: String::with_capacity(origin_key.len() + 64),
    };
    f(&mut lookup)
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

    #[test]
    fn archiving_belongs_to_one_profile_and_kind_and_survives_a_restart() {
        let (a, b) = (origin("a"), origin("b"));
        let mut archive = Archive::default();
        assert!(archive.put(Kind::Document, key(&a, "doc"), true));
        assert!(!archive.put(Kind::Document, key(&a, "doc"), true));
        assert!(archive.put(Kind::Sheet, key(&a, "sheet"), true));
        let restored: Archive =
            serde_json::from_slice(&serde_json::to_vec(&archive).unwrap()).unwrap();
        let (a_key, b_key) = (
            super::super::seen::origin_key(&a),
            super::super::seen::origin_key(&b),
        );
        let mut lookup = Lookup {
            archive: &restored,
            origin: &a_key,
            key: String::new(),
        };
        assert!(lookup.has(Kind::Document, "doc") && lookup.has(Kind::Sheet, "sheet"));
        assert!(!lookup.has(Kind::Sheet, "doc") && !lookup.has(Kind::Document, "sheet"));
        let mut other = Lookup {
            archive: &restored,
            origin: &b_key,
            key: String::new(),
        };
        assert!(!other.has(Kind::Document, "doc"));
        // Restoring brings it back.
        assert!(archive.put(Kind::Document, key(&a, "doc"), false));
        assert!(!archive.put(Kind::Document, key(&a, "doc"), false));
    }

    #[test]
    fn an_archived_document_is_kept_until_it_is_restored() {
        let a = origin("a");
        let metadata: DocumentMetadata = serde_json::from_value(serde_json::json!({
            "id": 7,
            "document_id": "d".repeat(32),
            "author_id": "b".repeat(32),
            "author_name": "worker",
            "title": "Plan",
            "created_at": "2026-11-28T10:00:00Z",
            "content_bytes": 2,
            "content_sha256": "0".repeat(64),
        }))
        .unwrap();
        let mut archive = Archive::default();
        let at = key(&a, &metadata.document_id);
        archive.kept.insert(at.clone(), metadata);
        assert!(archive.put(Kind::Document, at.clone(), true));
        let restored: Archive =
            serde_json::from_slice(&serde_json::to_vec(&archive).unwrap()).unwrap();
        assert_eq!(restored.kept[&at].title, "Plan");
        assert!(archive.put(Kind::Document, at.clone(), false));
        assert!(archive.kept.is_empty());
    }
}
