//! Which authored records this person has opened, kept beside the settings in
//! `agent-interface/seen.json`, so lists can tell new records from read ones.
//!
//! A document is seen per revision, so a newly published revision is new
//! again. Keys belong to the profile the record came from.

use std::{
    collections::{HashMap, VecDeque},
    fmt::Write,
    path::PathBuf,
    sync::{LazyLock, Mutex},
};

use agent_interface_roster::profiles::Identity;
use agent_interface_roster::views::{ReportContent, ReportItem};
use serde::{Deserialize, Serialize};

/// The most records remembered; the oldest are forgotten first.
const LIMIT: usize = 4096;

#[derive(Default, Deserialize, Serialize)]
struct Seen {
    /// Opened records, oldest first.
    keys: VecDeque<String>,
    /// Membership counts mirroring `keys`, rebuilt on load so lookups stay O(1)
    /// while legacy persisted duplicates remain accurate across eviction.
    #[serde(skip)]
    counts: HashMap<String, usize>,
}

impl Seen {
    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut seen = serde_json::from_slice::<Self>(bytes).ok()?;
        seen.rebuild_counts();
        Some(seen)
    }

    fn rebuild_counts(&mut self) {
        self.counts.clear();
        self.counts.reserve(self.keys.len());
        for key in &self.keys {
            *self.counts.entry(key.clone()).or_insert(0) += 1;
        }
    }

    fn contains(&self, key: &str) -> bool {
        self.counts.contains_key(key)
    }

    fn mark(&mut self, keys: &[String]) -> bool {
        let mut changed = false;
        for key in keys {
            if !self.counts.contains_key(key.as_str()) {
                self.keys.push_back(key.clone());
                self.counts.insert(key.clone(), 1);
                changed = true;
            }
        }
        if !changed {
            return false;
        }
        while self.keys.len() > LIMIT {
            if let Some(removed) = self.keys.pop_front()
                && let Some(count) = self.counts.get_mut(&removed)
            {
                if *count <= 1 {
                    self.counts.remove(&removed);
                } else {
                    *count -= 1;
                }
            }
        }
        true
    }

    /// The numbers of the responses `origin` has marks for by number alone,
    /// as they were kept before a response was named by its number and the
    /// time it was published.
    fn numbered(&self, origin: &str) -> Vec<u64> {
        let prefix = format!("{origin}|response|");
        self.counts
            .keys()
            .filter_map(|key| key.strip_prefix(&prefix)?.parse().ok())
            .collect()
    }

    /// Give each mark kept by number alone to the answer of that number
    /// among `answers`, each with the time it was published, in the mark's
    /// own place among the oldest. Whether any mark changed.
    fn adopt(&mut self, origin: &str, answers: &[(u64, &str)]) -> bool {
        let named: HashMap<String, String> = answers
            .iter()
            .map(|(id, at)| (format!("{origin}|response|{id}"), *at))
            .filter(|(key, _)| self.counts.contains_key(key))
            .map(|(key, at)| {
                let named = format!("{key}@{at}");
                (key, named)
            })
            .collect();
        if named.is_empty() {
            return false;
        }
        for key in &mut self.keys {
            if let Some(named) = named.get(key) {
                key.clone_from(named);
            }
        }
        self.rebuild_counts();
        true
    }

    /// Drop every mark `origin` keeps for a response by number alone.
    /// Whether there was one.
    fn forget_numbered(&mut self, origin: &str) -> bool {
        let prefix = format!("{origin}|response|");
        let before = self.keys.len();
        self.keys.retain(|key| {
            key.strip_prefix(&prefix)
                .is_none_or(|number| number.parse::<u64>().is_err())
        });
        if self.keys.len() == before {
            return false;
        }
        self.rebuild_counts();
        true
    }
}

static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(|| Mutex::new(load()));

fn path() -> Option<PathBuf> {
    Some(crate::desktop::settings::path()?.with_file_name("seen.json"))
}

fn load() -> Seen {
    let read = path()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| Seen::from_bytes(&bytes));
    read.unwrap_or_default()
}

/// Write the current records atomically on a background thread.
fn save() {
    static WRITE: Mutex<()> = Mutex::new(());
    save_beside_settings("seen.json", &WRITE, || {
        let keys = lock().keys.clone();
        serde_json::to_vec(&Seen {
            keys,
            counts: HashMap::new(),
        })
    });
}

/// Read JSON file `name` stored beside the settings, returning `T::default()`
/// when missing or unreadable.
pub(in crate::desktop) fn load_beside_settings<T: serde::de::DeserializeOwned + Default>(
    name: &str,
) -> T {
    crate::desktop::settings::path()
        .and_then(|path| std::fs::read(path.with_file_name(name)).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Write `name` beside the settings atomically on a background thread. Each
/// write takes the newest state from `json` under `write`, so a slower
/// earlier write never replaces a later one.
pub(in crate::desktop) fn save_beside_settings(
    name: &'static str,
    write: &'static Mutex<()>,
    json: fn() -> serde_json::Result<Vec<u8>>,
) {
    let Some(path) = crate::desktop::settings::path().map(|path| path.with_file_name(name)) else {
        return;
    };
    std::thread::spawn(move || {
        let _write = write.lock().unwrap_or_else(|poison| poison.into_inner());
        let (Ok(json), Some(directory)) = (json(), path.parent()) else {
            return;
        };
        let temporary = directory.join(format!(".{name}.{}.new", std::process::id()));
        let written = std::fs::create_dir_all(directory)
            .and_then(|()| std::fs::write(&temporary, json))
            .and_then(|()| std::fs::rename(&temporary, &path));
        if let Err(error) = written {
            let _ = std::fs::remove_file(&temporary);
            tracing::warn!(event = "seen_save_failed", file = name, %error, "Could not save {name}");
        }
    });
}

fn lock() -> std::sync::MutexGuard<'static, Seen> {
    SEEN.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Keys for one revision of a record, then for the record across revisions.
fn keys(item: &ReportItem, origin: &Identity) -> (String, Option<String>) {
    let (kind, thing) = match &item.content {
        ReportContent::Response { .. } => ("response", None),
        ReportContent::Document(metadata) => ("document", Some(metadata.document_id.clone())),
    };
    let base = format!("{}|{kind}", origin_key(origin));
    (
        format!("{base}|{}", revision(item)),
        thing.map(|thing| format!("{base}-thing|{thing}")),
    )
}

/// What names one revision of `item` within its kind. A response is named by
/// its number and the time it was published: the service has begun its
/// numbering again within one profile, and a number used a second time is
/// another response, not one already opened.
fn revision(item: &ReportItem) -> String {
    match &item.content {
        ReportContent::Response { .. } => format!("{}@{}", item.id, item.created_at),
        _ => item.id.to_string(),
    }
}

/// Scoped batch lookup against [`Seen`] for one precomputed profile origin key.
pub(super) struct Lookup<'a> {
    seen: &'a Seen,
    origin: &'a str,
    key: String,
}

impl<'a> Lookup<'a> {
    fn new(seen: &'a Seen, origin: &'a str) -> Self {
        Self {
            seen,
            origin,
            key: String::with_capacity(origin.len() + 64),
        }
    }

    fn contains_parts(&mut self, kind: &str, id: impl std::fmt::Display) -> bool {
        self.key.clear();
        let _ = write!(&mut self.key, "{}|{kind}|{id}", self.origin);
        self.seen.contains(&self.key)
    }

    /// Whether `item`'s revision has been opened, and (when unread) whether
    /// any revision of the same record has been opened.
    pub(super) fn item(&mut self, item: &ReportItem) -> (bool, bool) {
        let (kind, thing) = match &item.content {
            ReportContent::Response { .. } => ("response", None),
            ReportContent::Document(metadata) => ("document", Some(metadata.document_id.as_str())),
        };
        let seen = self.contains_parts(kind, revision(item));
        let known = if seen {
            false
        } else {
            thing.is_some_and(|id| {
                self.key.clear();
                let _ = write!(&mut self.key, "{}|{kind}-thing|{id}", self.origin);
                self.seen.contains(&self.key)
            })
        };
        (seen, known)
    }

    /// Whether a workbook revision has been opened, and (when unread) whether
    /// any revision of that workbook has been opened.
    pub(super) fn sheet(
        &mut self,
        revision_id: impl std::fmt::Display,
        sheet_id: impl std::fmt::Display,
    ) -> (bool, bool) {
        let seen = self.contains_parts("sheet", revision_id);
        let known = if seen {
            false
        } else {
            self.contains_parts("sheet-thing", sheet_id)
        };
        (seen, known)
    }
}

/// Run a short batch of read lookups under one lock of [`Seen`].
pub(super) fn lookup<R>(origin_key: &str, f: impl FnOnce(&mut Lookup<'_>) -> R) -> R {
    let guard = lock();
    let mut lookup = Lookup::new(&guard, origin_key);
    f(&mut lookup)
}

/// Told when what was opened changes, so the lists that mark it, observing
/// this, redraw at once.
#[derive(Default)]
pub(super) struct Opened;
impl gpui::Global for Opened {}

/// Remember that these keys were opened, and tell the lists that mark it.
pub(super) fn mark_keys(keys: &[String], cx: &mut gpui::App) {
    if !lock().mark(keys) {
        return;
    }
    cx.default_global::<Opened>();
    save();
}

/// The numbers of the responses `origin_key` has marks for by number alone.
pub(super) fn numbered_responses(origin_key: &str) -> Vec<u64> {
    lock().numbered(origin_key)
}

/// Give each mark `origin_key` keeps by number alone to the answer of that
/// number among `answers`, each with the time it was published.
pub(super) fn adopt_responses(origin_key: &str, answers: &[(u64, &str)], cx: &mut gpui::App) {
    if lock().adopt(origin_key, answers) {
        cx.default_global::<Opened>();
        save();
    }
}

/// Drop every mark `origin_key` keeps for a response by number alone.
pub(super) fn forget_numbered_responses(origin_key: &str, cx: &mut gpui::App) {
    if lock().forget_numbered(origin_key) {
        cx.default_global::<Opened>();
        save();
    }
}

/// Remember that the person opened `item`.
pub(super) fn mark(item: &ReportItem, origin: &Identity, cx: &mut gpui::App) {
    let (revision, thing) = keys(item, origin);
    mark_keys(
        &[Some(revision), thing]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>(),
        cx,
    );
}

/// The key of the profile a record came from.
pub(super) fn origin_key(identity: &Identity) -> String {
    format!(
        "bound:{}",
        serde_json::to_string(&[
            &identity.profile_id,
            &identity.installation_id,
            &identity.lifecycle_id
        ])
        .expect("identity key")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seen_and_discussion_keys_belong_to_one_profile_lifecycle() {
        let a = Identity {
            profile_id: "a".into(),
            installation_id: "i".into(),
            lifecycle_id: "l".into(),
        };
        let key = origin_key(&a);
        for other in [
            Identity {
                profile_id: "b".into(),
                ..a.clone()
            },
            Identity {
                installation_id: "j".into(),
                ..a.clone()
            },
            Identity {
                lifecycle_id: "m".into(),
                ..a.clone()
            },
        ] {
            assert_ne!(key, origin_key(&other));
        }
        let item = ReportItem {
            id: 7,
            author: "worker".into(),
            author_id: Some("b".repeat(32)),
            registered: true,
            created_at: "2026-01-01T00:00:00Z".into(),
            conversation_id: Some("7".into()),
            content: ReportContent::Response {
                question: "Q".into(),
                answer: "A".into(),
                action: String::new(),
                superseded_by: None,
                blocks: Vec::new(),
                part_of: None,
                began: None,
            },
        };
        let restored = Identity {
            lifecycle_id: "restored".into(),
            ..a.clone()
        };
        let mut seen = Seen::default();
        let bound = keys(&item, &a).0;
        assert!(!seen.contains(&bound));
        assert!(seen.mark(std::slice::from_ref(&bound)));
        assert!(seen.contains(&bound));
        assert!(!seen.contains(&keys(&item, &restored).0));
    }

    #[test]
    fn a_response_number_used_again_is_unread() {
        let origin = Identity {
            profile_id: "a".into(),
            installation_id: "i".into(),
            lifecycle_id: "l".into(),
        };
        let response = |created_at: &str| ReportItem {
            id: 1,
            author: "worker".into(),
            author_id: Some("b".repeat(32)),
            registered: true,
            created_at: created_at.into(),
            conversation_id: Some("1".into()),
            content: ReportContent::Response {
                question: "Q".into(),
                answer: "A".into(),
                action: String::new(),
                superseded_by: None,
                blocks: Vec::new(),
                part_of: None,
                began: None,
            },
        };
        let (earlier, later) = (
            response("2026-11-01T00:00:00Z"),
            response("2026-12-06T10:56:36.686Z"),
        );
        let mut seen = Seen::default();
        // A mark as it was kept before, by the number alone, and the earlier
        // response opened since.
        seen.mark(&[format!("{}|response|1", origin_key(&origin))]);
        seen.mark(&[keys(&earlier, &origin).0]);
        let key = origin_key(&origin);
        let mut lookup = Lookup::new(&seen, &key);
        assert_eq!(lookup.item(&earlier), (true, false));
        assert_eq!(lookup.item(&later), (false, false));
    }

    #[test]
    fn a_mark_kept_by_number_alone_goes_to_the_answer_of_that_number_or_is_dropped() {
        let (a, b) = ("bound:[\"a\"]", "bound:[\"b\"]");
        let mut seen = Seen::default();
        seen.mark(&[
            format!("{a}|response|3"),
            format!("{a}|document|3"),
            format!("{a}|response|7"),
            format!("{a}|response|9@2026-12-01T10:00:00Z"),
            format!("{b}|response|3"),
        ]);
        let mut numbered = seen.numbered(a);
        numbered.sort_unstable();
        assert_eq!(numbered, [3, 7]);
        // The answer of that number takes the mark, in its place; a number
        // no answer here has keeps its mark as it was.
        assert!(seen.adopt(
            a,
            &[(3, "2026-11-20T10:00:00Z"), (5, "2026-11-21T10:00:00Z")]
        ));
        assert!(!seen.adopt(a, &[(3, "2026-11-20T10:00:00Z")]));
        assert_eq!(seen.keys[0], format!("{a}|response|3@2026-11-20T10:00:00Z"));
        assert!(seen.contains(&format!("{a}|response|3@2026-11-20T10:00:00Z")));
        assert!(!seen.contains(&format!("{a}|response|3")));
        assert_eq!(seen.numbered(a), [7]);
        // Dropping them leaves every other mark: the named ones, the
        // documents, and another profile's.
        assert!(seen.forget_numbered(a));
        assert!(!seen.forget_numbered(a));
        assert!(seen.numbered(a).is_empty());
        assert_eq!(seen.keys.len(), 4);
        assert!(seen.contains(&format!("{a}|document|3")));
        assert!(seen.contains(&format!("{a}|response|9@2026-12-01T10:00:00Z")));
        assert_eq!(seen.numbered(b), [3]);
    }

    #[test]
    fn seen_matches_deque_reference_across_duplicates_over_limit_and_eviction() {
        // Legacy file with duplicates at both ends and > LIMIT entries.
        let mut raw_keys = VecDeque::with_capacity(LIMIT + 4);
        raw_keys.push_back("dup-both".to_owned());
        raw_keys.push_back("dup-front".to_owned());
        raw_keys.push_back("dup-front".to_owned());
        for i in 0..(LIMIT - 1) {
            raw_keys.push_back(format!("k-{i:05}"));
        }
        raw_keys.push_back("dup-both".to_owned());
        raw_keys.push_back("tail".to_owned());
        assert_eq!(raw_keys.len(), LIMIT + 4);

        let json = serde_json::to_vec(&Seen {
            keys: raw_keys.clone(),
            counts: HashMap::new(),
        })
        .unwrap();
        let mut seen = Seen::from_bytes(&json).unwrap();
        let mut reference = raw_keys;

        let check_parity = |seen: &Seen, reference: &VecDeque<String>, probe: &[&str]| {
            assert_eq!(seen.keys, *reference);
            for key in reference {
                assert!(seen.contains(key), "missing live key {key}");
            }
            for &key in probe {
                assert_eq!(
                    seen.contains(key),
                    reference.iter().any(|stored| stored == key),
                    "membership mismatch for {key}"
                );
            }
        };

        let probes = [
            "dup-both",
            "dup-front",
            "k-00000",
            "k-00001",
            "k-00002",
            "tail",
            "new-a",
            "new-b",
            "absent",
        ];

        // Load preserves over-limit queue without eager trim.
        check_parity(&seen, &reference, &probes);

        // Marking only existing keys does not change or evict an over-limit queue.
        let existing_batch = vec!["dup-both".to_owned(), "tail".to_owned()];
        assert!(!seen.mark(&existing_batch));
        assert_eq!(seen.keys.len(), LIMIT + 4);
        check_parity(&seen, &reference, &probes);

        // A batch with repeated new keys appends each once, then trims to LIMIT.
        // Evicting the front copy of `dup-both` must keep `dup-both` visible
        // because its trailing copy survives, while both front copies of
        // `dup-front` are evicted and disappear.
        let batch = vec![
            "new-a".to_owned(),
            "new-a".to_owned(),
            "dup-both".to_owned(),
            "new-b".to_owned(),
        ];
        assert!(seen.mark(&batch));
        for key in &batch {
            if !reference.contains(key) {
                reference.push_back(key.clone());
            }
        }
        while reference.len() > LIMIT {
            reference.pop_front();
        }
        assert_eq!(seen.keys.len(), LIMIT);
        assert!(seen.contains("dup-both"));
        assert!(!seen.contains("dup-front"));
        assert!(seen.contains("new-a"));
        assert!(seen.contains("new-b"));
        check_parity(&seen, &reference, &probes);

        // Reinserting an evicted key succeeds and evicts the next oldest key.
        let reinsert = vec!["dup-front".to_owned()];
        assert!(seen.mark(&reinsert));
        reference.push_back("dup-front".to_owned());
        reference.pop_front();
        check_parity(&seen, &reference, &probes);

        // Reloading serialized state preserves exact FIFO order and membership.
        let reloaded = Seen::from_bytes(&serde_json::to_vec(&seen).unwrap()).unwrap();
        check_parity(&reloaded, &reference, &probes);
    }

    #[test]
    fn batch_lookup_matches_origin_escaping_and_revision_states() {
        let origin = Identity {
            profile_id: "p\"a\\b".into(),
            installation_id: "i|1".into(),
            lifecycle_id: "l-1".into(),
        };
        let other = Identity {
            lifecycle_id: "l-2".into(),
            ..origin.clone()
        };
        let doc = |id: u64, doc_id: &str| ReportItem {
            id,
            author: "worker".into(),
            author_id: Some("b".repeat(32)),
            registered: true,
            created_at: "2026-12-01T10:00:00Z".into(),
            conversation_id: None,
            content: ReportContent::Document(agent_interface_roster::views::DocumentMetadata {
                id,
                document_id: doc_id.into(),
                author_id: "b".repeat(32),
                author_name: "worker".into(),
                agent_name: Some("worker".into()),
                title: "Spec".into(),
                created_at: "2026-12-01T10:00:00Z".into(),
                content_bytes: 100,
                content_sha256: "0".repeat(64),
                supersedes_id: None,
                superseded_by: None,
                summary: None,
                origin: None,
            }),
        };
        let doc_v1 = doc(10, "doc-1");
        let doc_v2 = doc(11, "doc-1");
        let doc_new = doc(12, "doc-2");

        let mut seen = Seen::default();
        let (rev_key, thing_key) = keys(&doc_v1, &origin);
        seen.mark(&[rev_key, thing_key.unwrap()]);
        let okey = origin_key(&origin);
        seen.mark(&[
            format!("{okey}|sheet|rev-1"),
            format!("{okey}|sheet-thing|sheet-1"),
        ]);

        let mut lookup = Lookup::new(&seen, &okey);
        assert_eq!(lookup.item(&doc_v1), (true, false));
        assert_eq!(lookup.item(&doc_v2), (false, true));
        assert_eq!(lookup.item(&doc_new), (false, false));
        assert_eq!(lookup.sheet("rev-1", "sheet-1"), (true, false));
        assert_eq!(lookup.sheet("rev-2", "sheet-1"), (false, true));
        assert_eq!(lookup.sheet("rev-3", "sheet-2"), (false, false));

        // Different lifecycle must not match.
        let other_key = origin_key(&other);
        let mut other_lookup = Lookup::new(&seen, &other_key);
        assert_eq!(other_lookup.item(&doc_v1), (false, false));
        assert_eq!(other_lookup.item(&doc_v2), (false, false));
        assert_eq!(other_lookup.sheet("rev-1", "sheet-1"), (false, false));
    }
}
