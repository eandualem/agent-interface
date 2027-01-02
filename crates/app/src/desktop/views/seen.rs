//! Which authored records this person has opened, kept beside the settings in
//! `agent-interface/seen.log` (preserving any legacy `agent-interface/seen.json`
//! marks), so lists can tell new records from read ones.
//!
//! A document is seen per revision, so a newly published revision is new
//! again. Keys belong to the profile the record came from.

use std::{
    collections::HashSet,
    fmt::Write,
    path::{Path, PathBuf},
    sync::{Condvar, LazyLock, Mutex},
};

use agent_interface_roster::profiles::Identity;
use agent_interface_roster::views::{ReportContent, ReportItem};
use serde::Deserialize;

const LEGACY_FILE: &str = "seen.json";
const DELTA_FILE: &str = "seen.log";

#[derive(Deserialize)]
struct LegacySeen {
    keys: Vec<String>,
}

#[derive(Default)]
struct Seen {
    /// Opened record keys loaded from legacy `seen.json` and `seen.log`.
    keys: HashSet<String>,
}

impl Seen {
    fn load_from(legacy: &Path, delta: &Path) -> Self {
        let mut seen = Self::default();
        if let Ok(bytes) = std::fs::read(legacy)
            && let Ok(parsed) = serde_json::from_slice::<LegacySeen>(&bytes)
        {
            seen.keys.extend(parsed.keys);
        }
        if let Err(error) = seen.load_deltas(delta)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                event = "seen_load_failed",
                file = DELTA_FILE,
                %error,
                "Could not read {DELTA_FILE}"
            );
        }
        seen
    }

    fn load_deltas(&mut self, path: &Path) -> std::io::Result<()> {
        use std::io::BufRead;
        let file = open_regular(path, false)?;
        let mut reader = std::io::BufReader::new(file);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line)? > 0 {
            let trimmed = line.trim_ascii();
            if !trimmed.is_empty()
                && let Ok(key) = serde_json::from_slice::<String>(trimmed)
            {
                self.keys.insert(key);
            }
            line.clear();
        }
        Ok(())
    }

    fn contains(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    /// Record `keys` in memory and return only the newly added ones.
    fn mark(&mut self, keys: &[String]) -> Vec<String> {
        let mut added = Vec::new();
        for key in keys {
            if !self.keys.contains(key.as_str()) {
                self.keys.insert(key.clone());
                added.push(key.clone());
            }
        }
        added
    }
}

static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(|| Mutex::new(load()));

fn delta_path() -> Option<PathBuf> {
    Some(crate::desktop::settings::path()?.with_file_name(DELTA_FILE))
}

fn load() -> Seen {
    let Some(settings) = crate::desktop::settings::path() else {
        return Seen::default();
    };
    Seen::load_from(
        &settings.with_file_name(LEGACY_FILE),
        &settings.with_file_name(DELTA_FILE),
    )
}

fn open_regular(path: &Path, append: bool) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut options = std::fs::OpenOptions::new();
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    if append {
        options.create(true).append(true).mode(0o600);
    } else {
        options.read(true);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    if append && metadata.permissions().mode() & 0o777 != 0o600 {
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Append newly opened keys to `path` as newline-delimited JSON strings,
/// keeping owner-only permissions and isolating any prior partial final line.
fn append_deltas(path: &Path, keys: &[String]) -> std::io::Result<()> {
    use std::io::Write;
    if keys.is_empty() {
        return Ok(());
    }
    let directory = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no directory"))?;
    std::fs::create_dir_all(directory)?;
    let mut file = open_regular(path, true)?;
    // Lead with a newline so any torn prior final line stays isolated.
    let mut payload = vec![b'\n'];
    for key in keys {
        serde_json::to_writer(&mut payload, key).map_err(std::io::Error::other)?;
        payload.push(b'\n');
    }
    file.write_all(&payload)?;
    file.sync_all()
}

struct PendingState {
    keys: Vec<String>,
    writing: bool,
}

struct PendingQueue {
    state: Mutex<PendingState>,
    done: Condvar,
}

impl PendingQueue {
    const fn new() -> Self {
        Self {
            state: Mutex::new(PendingState {
                keys: Vec::new(),
                writing: false,
            }),
            done: Condvar::new(),
        }
    }

    fn begin_flush(&self, added: Vec<String>) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.keys.extend(added);
        if state.writing || state.keys.is_empty() {
            return false;
        }
        state.writing = true;
        true
    }

    fn drain(&self, path: &Path) {
        loop {
            let mut batch = {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                if state.keys.is_empty() {
                    state.writing = false;
                    self.done.notify_all();
                    return;
                }
                std::mem::take(&mut state.keys)
            };
            if let Err(error) = append_deltas(path, &batch) {
                tracing::warn!(
                    event = "seen_save_failed",
                    file = DELTA_FILE,
                    %error,
                    "Could not save {DELTA_FILE}"
                );
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                batch.extend(std::mem::take(&mut state.keys));
                state.keys = batch;
                state.writing = false;
                self.done.notify_all();
                return;
            }
        }
    }

    fn wait_until_idle(&self, limit: std::time::Duration) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let _ = self
            .done
            .wait_timeout_while(state, limit, |state| state.writing);
    }
}

static PENDING: PendingQueue = PendingQueue::new();

/// Append newly opened keys (or retry an idle failed batch) to `seen.log` on a
/// background thread without rewriting previously persisted read marks.
fn enqueue_append(added: Vec<String>) {
    if !PENDING.begin_flush(added) {
        return;
    }
    let Some(path) = delta_path() else {
        let mut state = PENDING
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.keys.clear();
        state.writing = false;
        PENDING.done.notify_all();
        return;
    };
    std::thread::spawn(move || PENDING.drain(&path));
}

/// Before the process exits, kick any idle queued read marks once and wait at
/// most `limit` for the background writer to finish.
pub(in crate::desktop) fn finish_saves(limit: std::time::Duration) {
    enqueue_append(Vec::new());
    PENDING.wait_until_idle(limit);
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
        if let Ok(json) = json() {
            let _ = write_to(&path, name, &json);
        }
    });
}

/// Write `json` to `path` atomically, here and now, readable by its owner
/// only, saying when it could not.
pub(in crate::desktop) fn write_to(
    path: &std::path::Path,
    name: &str,
    json: &[u8],
) -> std::io::Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let directory = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no directory"))?;
    let temporary = directory.join(format!(".{name}.{}.new", std::process::id()));
    let written = std::fs::create_dir_all(directory)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&temporary)
        })
        .and_then(|mut file| file.write_all(json).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&temporary, path));
    if let Err(error) = &written {
        let _ = std::fs::remove_file(&temporary);
        tracing::warn!(event = "seen_save_failed", file = name, %error, "Could not save {name}");
    }
    written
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
    if keys.is_empty() {
        return;
    }
    let added = lock().mark(keys);
    if !added.is_empty() {
        cx.default_global::<Opened>();
    }
    enqueue_append(added);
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
        assert_eq!(seen.mark(std::slice::from_ref(&bound)), vec![bound.clone()]);
        assert!(seen.mark(std::slice::from_ref(&bound)).is_empty());
        assert!(seen.contains(&bound));
        assert!(!seen.contains(&keys(&item, &restored).0));
    }

    #[test]
    fn persists_more_than_4096_keys_across_reload_without_rewriting_legacy() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::TempDir::new().unwrap();
        let legacy = dir.path().join(LEGACY_FILE);
        let delta = dir.path().join(DELTA_FILE);

        let origin = origin_key(&Identity {
            profile_id: "profile-a".into(),
            installation_id: "install-1".into(),
            lifecycle_id: "life-1".into(),
        });
        let legacy_a = format!("{origin}|response|0@2026-01-01T00:00:00Z");
        let legacy_b = format!("{origin}|response|1@2026-01-01T00:00:00Z");
        let legacy_json =
            serde_json::json!({ "keys": [&legacy_a, &legacy_b, &legacy_a] }).to_string();
        std::fs::write(&legacy, &legacy_json).unwrap();

        let mut seen = Seen::load_from(&legacy, &delta);
        assert_eq!(seen.keys.len(), 2);
        assert!(seen.mark(std::slice::from_ref(&legacy_a)).is_empty());
        assert!(!delta.exists());

        let batch: Vec<String> = (0..4100)
            .map(|i| format!("{origin}|document|{i}"))
            .collect();
        let added = seen.mark(&batch);
        append_deltas(&delta, &added).unwrap();

        let prefix = std::fs::read(&delta).unwrap();
        let extra = format!("{origin}|document|4100");
        let added_extra = seen.mark(std::slice::from_ref(&extra));
        append_deltas(&delta, &added_extra).unwrap();

        let after_extra = std::fs::read(&delta).unwrap();
        assert!(after_extra.starts_with(&prefix));
        assert_eq!(
            after_extra.len() - prefix.len(),
            serde_json::to_string(&extra).unwrap().len() + 2
        );
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), legacy_json);
        assert_eq!(
            std::fs::metadata(&delta).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let reloaded = Seen::load_from(&legacy, &delta);
        assert_eq!(reloaded.keys.len(), 4103);
        assert!(reloaded.contains(&legacy_a));
        assert!(reloaded.contains(&legacy_b));
        assert!(reloaded.contains(&batch[0]));
        assert!(reloaded.contains(&extra));
        assert!(!reloaded.contains(&format!("{origin}|document|4101")));
    }

    #[test]
    fn failed_append_retries_on_same_key_mark_and_stays_quiet_when_clean() {
        let dir = tempfile::TempDir::new().unwrap();
        let legacy = dir.path().join(LEGACY_FILE);
        let delta = dir.path().join(DELTA_FILE);
        let key = "bound:[\"p\",\"i\",\"l\"]|document|42".to_owned();

        let mut seen = Seen::default();
        let queue = PendingQueue::new();

        // Force a real append failure by placing a directory at the log path.
        std::fs::create_dir(&delta).unwrap();
        let first = seen.mark(std::slice::from_ref(&key));
        assert_eq!(first, vec![key.clone()]);
        assert!(queue.begin_flush(first));
        queue.drain(&delta);
        assert!(delta.is_dir());

        // Reopening the same key yields no new in-memory key, yet kicks the idle dirty queue.
        std::fs::remove_dir(&delta).unwrap();
        let repeat = seen.mark(std::slice::from_ref(&key));
        assert!(repeat.is_empty());
        assert!(queue.begin_flush(repeat));
        queue.drain(&delta);

        // Repeated clean reads do no further flush work.
        let clean = seen.mark(std::slice::from_ref(&key));
        assert!(clean.is_empty());
        assert!(!queue.begin_flush(clean));

        let reloaded = Seen::load_from(&legacy, &delta);
        assert!(reloaded.contains(&key));
    }

    #[test]
    fn quit_drain_flushes_queued_marks_and_bounds_wait() {
        let dir = tempfile::TempDir::new().unwrap();
        let legacy = dir.path().join(LEGACY_FILE);
        let delta = dir.path().join(DELTA_FILE);
        let key = "bound:[\"p\",\"i\",\"l\"]|document|99".to_owned();
        let queue = std::sync::Arc::new(PendingQueue::new());

        // Queue a mark on a failed append so it sits idle waiting for a kick.
        std::fs::create_dir(&delta).unwrap();
        assert!(queue.begin_flush(vec![key.clone()]));
        queue.drain(&delta);
        std::fs::remove_dir(&delta).unwrap();

        // Quit kicks the idle dirty queue once and waits until persistence finishes.
        assert!(queue.begin_flush(Vec::new()));
        let worker = std::thread::spawn({
            let queue = std::sync::Arc::clone(&queue);
            let delta = delta.clone();
            move || queue.drain(&delta)
        });
        queue.wait_until_idle(std::time::Duration::from_secs(2));
        // Must already be persisted and idle before joining the worker thread.
        assert!(Seen::load_from(&legacy, &delta).contains(&key));
        assert!(!queue.begin_flush(Vec::new()));
        worker.join().unwrap();

        // If a writer stays active past the quit budget, wait returns bounded.
        assert!(queue.begin_flush(vec!["bound:[\"p\",\"i\",\"l\"]|document|100".into()]));
        queue.wait_until_idle(std::time::Duration::from_millis(10));
        assert!(!queue.begin_flush(Vec::new()));
    }

    #[test]
    fn recovers_from_torn_final_line_and_preserves_private_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::TempDir::new().unwrap();
        let legacy = dir.path().join(LEGACY_FILE);
        let delta = dir.path().join(DELTA_FILE);

        let mut torn = Vec::new();
        torn.extend_from_slice(b"\"key-before-1\"\n\"key-before-2\"\n\"key-torn-\xf0\x9f");
        std::fs::write(&delta, &torn).unwrap();
        std::fs::set_permissions(&delta, std::fs::Permissions::from_mode(0o644)).unwrap();

        let mut seen = Seen::load_from(&legacy, &delta);
        assert_eq!(seen.keys.len(), 2);
        assert!(seen.contains("key-before-1"));
        assert!(seen.contains("key-before-2"));

        let fresh = vec!["key-after".to_owned(), "key-with\nnewline".to_owned()];
        let added = seen.mark(&fresh);
        assert_eq!(added, fresh);
        append_deltas(&delta, &added).unwrap();

        assert_eq!(
            std::fs::metadata(&delta).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let reloaded = Seen::load_from(&legacy, &delta);
        assert_eq!(reloaded.keys.len(), 4);
        assert!(reloaded.contains("key-before-1"));
        assert!(reloaded.contains("key-before-2"));
        assert!(reloaded.contains("key-after"));
        assert!(reloaded.contains("key-with\nnewline"));
    }
}
