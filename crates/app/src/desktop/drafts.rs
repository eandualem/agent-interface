//! Desktop-only opt-in draft recovery and guarded uncertain-send persistence.
//!
//! Only fields that explicitly construct a [`DraftKey`] can reach this store:
//! - the shared discussion composer (Documents, Responses, Sheets, Skills,
//!   Policies, Interactions), keyed by stable artifact identity while keeping
//!   original revision metadata;
//! - decision notes (only when non-empty note text exists, never standalone
//!   unsubmitted option choices and never question text) and unknown submitted
//!   decision batches;
//! - live connection "Ask for changes" notes (`Form::Revise` only).
//!
//! Setup briefs, masked secrets, tokens, sign-in/join/Pro codes, account/Git
//! identities, connection IDs (`Form::Connect`), one-line inputs, terminals
//! and browser inputs never touch this module.
//!
//! Files live locally beside the desktop settings under `drafts/<hash>.json`
//! (one atomic `0600` file per `profile_id`, inside a `0700` directory) and
//! are never synced or sent to Agent Interface Core.

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use agent_interface_roster::{
    conversations::{Anchor as StoredAnchor, Kind},
    profiles::Identity,
    sheets::{Anchor as SheetAnchor, Id as SheetId},
    views::decisions::AnswerDraft,
};
use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const DIR: &str = "drafts";
const SCHEMA_VERSION: u32 = 1;

/// How long typing pauses before a dirty profile's drafts are written to disk.
const SAVE_AFTER: Duration = Duration::from_millis(400);

/// Agent Interface Core honors request-ID idempotency for seven days from the
/// UUIDv7's own timestamp (`ARCHITECTURE.md`).
pub(in crate::desktop) const IDEMPOTENCY_WINDOW_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Profile lifecycle origin recorded on uncertain outgoing sends so exact
/// replay never silently crosses an installation or lifecycle boundary, while
/// editable drafts remain recoverable across reconnects.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(in crate::desktop) struct Origin {
    pub installation_id: String,
    pub lifecycle_id: String,
}

impl Origin {
    pub(in crate::desktop) fn from_identity(identity: &Identity) -> Self {
        Self {
            installation_id: identity.installation_id.clone(),
            lifecycle_id: identity.lifecycle_id.clone(),
        }
    }

    pub(in crate::desktop) fn matches(&self, identity: &Identity) -> bool {
        self.installation_id == identity.installation_id
            && self.lifecycle_id == identity.lifecycle_id
    }
}

/// Stable artifact identity for a shared discussion composer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::desktop) enum DiscussionKey {
    Artifact { kind: Kind, id: String },
    ResponseRecord { id: u64, created_at: String },
}

impl DiscussionKey {
    fn storage_key(&self) -> String {
        match self {
            Self::Artifact { kind, id } => format!("discussion:{}:{id}", kind.name()),
            Self::ResponseRecord { id, created_at } => {
                format!("discussion:response-record:{id}@{created_at}")
            }
        }
    }
}

/// Strictly opt-in allow-list of persistable desktop text surfaces.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::desktop) enum DraftKey {
    Discussion(DiscussionKey),
    DecisionNote {
        decision_id: String,
    },
    DecisionBatch,
    ConnectionRevise {
        generation: String,
        message_id: String,
    },
}

impl DraftKey {
    pub(in crate::desktop) const DECISION_NOTE_PREFIX: &'static str = "decision:note:";

    pub(in crate::desktop) fn storage_key(&self) -> String {
        match self {
            Self::Discussion(key) => key.storage_key(),
            Self::DecisionNote { decision_id } => {
                format!("{}{decision_id}", Self::DECISION_NOTE_PREFIX)
            }
            Self::DecisionBatch => "decision:batch".to_owned(),
            Self::ConnectionRevise {
                generation,
                message_id,
            } => format!("connection:revise:{generation}:{message_id}"),
        }
    }
}

/// Serializable mirror of [`SheetAnchor`] for exact Sheet feedback replay.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(in crate::desktop) struct PersistedSheetAnchor {
    pub tab_id: String,
    pub row_ids: Vec<String>,
    pub column_ids: Vec<String>,
}

impl PersistedSheetAnchor {
    pub(in crate::desktop) fn from_anchor(anchor: &SheetAnchor) -> Self {
        Self {
            tab_id: anchor.tab_id.to_string(),
            row_ids: anchor.row_ids.iter().map(ToString::to_string).collect(),
            column_ids: anchor.column_ids.iter().map(ToString::to_string).collect(),
        }
    }

    pub(in crate::desktop) fn to_anchor(&self) -> Option<SheetAnchor> {
        let tab_id = SheetId::parse(&self.tab_id)?;
        let row_ids = self
            .row_ids
            .iter()
            .map(SheetId::parse)
            .collect::<Option<Vec<_>>>()?;
        let column_ids = self
            .column_ids
            .iter()
            .map(SheetId::parse)
            .collect::<Option<Vec<_>>>()?;
        Some(SheetAnchor {
            tab_id,
            row_ids,
            column_ids,
        })
    }
}

/// Serializable mirror of [`AnswerDraft`] for exact Decision batch replay
/// (including option-only siblings in an unknown batch; never stores question text).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(in crate::desktop) struct PersistedAnswerDraft {
    pub decision_id: String,
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The note's persisted `edit_gen` captured at submit time so replay after
    /// restart clears only the submitted edit and never a newer edit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_edit_gen: Option<u64>,
}

impl PersistedAnswerDraft {
    pub(in crate::desktop) fn from_draft(draft: &AnswerDraft, note_edit_gen: Option<u64>) -> Self {
        Self {
            decision_id: draft.decision_id.clone(),
            revision: draft.revision,
            option_id: draft.option_id.clone(),
            note: draft.note.clone(),
            note_edit_gen,
        }
    }

    pub(in crate::desktop) fn to_answer_draft(&self) -> AnswerDraft {
        AnswerDraft {
            decision_id: self.decision_id.clone(),
            revision: self.revision,
            option_id: self.option_id.clone(),
            note: self.note.clone(),
        }
    }
}

/// Current editable text plus minimal recovery metadata (never edit history,
/// never decision question text, never image bytes or filesystem paths).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::desktop) enum DraftData {
    Discussion {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipient: Option<String>,
        /// Basename-only labels (e.g. `diagram.png`, `pasted image`) so restore
        /// can indicate which attached images were dropped. Never paths or bytes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dropped_images: Vec<String>,
    },
    /// Stored only while `note` has non-whitespace text. Never stored for a
    /// standalone unsubmitted option choice without a note.
    DecisionNote {
        note: String,
        wording_revision: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option_id: Option<String>,
    },
    ConnectionRevise {
        peer_id: String,
        generation: String,
        message_id: String,
        note: String,
    },
}

impl DraftData {
    fn is_persistable(&self) -> bool {
        match self {
            Self::Discussion {
                text,
                dropped_images,
                ..
            } => !text.trim().is_empty() || !dropped_images.is_empty(),
            // Never persist standalone unsubmitted option choices without a note.
            Self::DecisionNote { note, .. } => !note.trim().is_empty(),
            Self::ConnectionRevise { note, .. } => !note.trim().is_empty(),
        }
    }
}

/// Exact wire payload for an in-flight or uncertain submission so an explicit
/// retry replays the identical method, route, body and request ID.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::desktop) enum OutgoingPayload {
    StoredConversation {
        artifact_kind: Kind,
        artifact_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipient: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor: Option<StoredAnchor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor_label: Option<String>,
        /// Already-uploaded Core attachment IDs in order (never raw bytes/paths).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<String>,
        /// Basename-only labels of images already uploaded before POST, kept
        /// separate from `dropped_images` so exact same-ID retry still works
        /// while Edit as new or refusal still warns which images were dropped.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        uploaded_image_labels: Vec<String>,
        /// Basename-only labels of images that were not uploaded yet (blocks
        /// exact replay after restart).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dropped_images: Vec<String>,
    },
    FeedbackFallback {
        item_id: u64,
        is_document: bool,
        author_id: String,
        target_session: String,
        message: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor_label: Option<String>,
    },
    SheetFeedback {
        sheet_id: String,
        observed_revision_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor: Option<PersistedSheetAnchor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor_label: Option<String>,
    },
    DecisionBatch {
        answers: Vec<PersistedAnswerDraft>,
    },
    ConnectionRevise {
        peer_id: String,
        generation: String,
        message_id: String,
        note: String,
        /// The note's persisted `edit_gen` captured at submit time so replay
        /// after restart clears only the submitted edit and never a newer edit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note_edit_gen: Option<u64>,
    },
}

/// An outgoing submission durably recorded before dispatch.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub(in crate::desktop) struct Outgoing {
    pub request_id: String,
    pub origin: Origin,
    /// `true` once the outcome is unknown (`Unknown` / `AlreadyPending` /
    /// restarted while in flight). Any subsequent refusal or conflict never
    /// clears uncertainty or allocates a new request ID automatically.
    #[serde(default)]
    pub was_uncertain: bool,
    /// `true` once Core returned a request conflict after prior uncertainty:
    /// blocks retrying the same ID while preserving text and "may have been
    /// sent" across restart for explicit Edit as new / Discard.
    #[serde(default)]
    pub replay_conflicted: bool,
    /// Set when a submission was definitively refused while a newer editable
    /// draft already existed at the same key, preserving the refused message
    /// alongside the newer draft without ever marking it uncertain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused_reason: Option<String>,
    pub payload: OutgoingPayload,
}

/// Outcome of settling a definite refusal against the shared draft store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::desktop) enum RefusalSettlement {
    /// Outgoing slot cleared (either no draft to restore or already uncertain).
    Cleared,
    /// Outgoing slot cleared and the refused text restored as current draft.
    RestoredDraft(u64),
    /// A newer draft already existed, so the refused submission stays in the
    /// single outgoing slot with `refused_reason` until retried or discarded.
    KeptRefusedOutgoing,
}

/// One persisted entry per [`DraftKey`], separating current editable draft
/// text (with monotonic `edit_gen`) from an in-flight/uncertain submission so
/// a newer edit always survives confirmed completion of an earlier send.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub(in crate::desktop) struct Record {
    #[serde(default)]
    pub edit_gen: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<DraftData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outgoing: Option<Outgoing>,
    /// Set when the person edits or releases an uncertain send while keeping
    /// draft text, so the UI warns that the earlier attempt may have arrived.
    #[serde(default)]
    pub prior_may_have_arrived: bool,
}

impl Record {
    fn is_empty(&self) -> bool {
        self.draft.is_none() && self.outgoing.is_none() && !self.prior_may_have_arrived
    }
}

/// Whether an uncertain outgoing submission may be replayed verbatim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::desktop) enum ReplayCheck {
    Allowed,
    Expired { sent_at: Option<String> },
    OriginMismatch,
}

/// Validate a simple 32-char lowercase UUIDv7 and extract its 48-bit Unix
/// millisecond timestamp. Returns `None` for any other format or version.
pub(in crate::desktop) fn request_id_timestamp_ms(request_id: &str) -> Option<u64> {
    if request_id.len() != 32
        || !request_id
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let parsed = uuid::Uuid::parse_str(request_id).ok()?;
    if parsed.get_version_num() != 7 {
        return None;
    }
    let bytes = parsed.as_bytes();
    Some(u64::from_be_bytes([
        0, 0, bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5],
    ]))
}

/// Current wall-clock Unix time in milliseconds.
pub(in crate::desktop) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Whether `request_id` is past Core's 7-day idempotency window at `now_ms`.
/// Unparseable IDs are conservatively treated as expired so blind resend is
/// never allowed.
pub(in crate::desktop) fn is_expired_idempotency(request_id: &str, now_ms: u64) -> bool {
    match request_id_timestamp_ms(request_id) {
        Some(ts) => now_ms.saturating_sub(ts) >= IDEMPOTENCY_WINDOW_MS,
        None => true,
    }
}

/// Local human-readable timestamp of a UUIDv7 request ID, for guiding the
/// person to check conversation/history near the send time.
pub(in crate::desktop) fn send_time_label(request_id: &str) -> Option<String> {
    let ms = request_id_timestamp_ms(request_id)? as i64;
    let dt = Local.timestamp_millis_opt(ms).single()?;
    Some(dt.format("%Y-%m-%d %H:%M").to_string())
}

/// Check whether a request (`request_id`, optional `origin`) may replay
/// verbatim against `current_identity` at `now_ms`.
pub(in crate::desktop) fn check_replay_parts(
    request_id: &str,
    origin: Option<&Origin>,
    current_identity: Option<&Identity>,
    now_ms: u64,
) -> ReplayCheck {
    if is_expired_idempotency(request_id, now_ms) {
        return ReplayCheck::Expired {
            sent_at: send_time_label(request_id),
        };
    }
    if let (Some(origin), Some(current)) = (origin, current_identity)
        && !origin.matches(current)
    {
        return ReplayCheck::OriginMismatch;
    }
    ReplayCheck::Allowed
}

/// Check whether `outgoing` may replay verbatim against `current_identity` at
/// `now_ms`. Checks 7-day idempotency age and installation/lifecycle origin.
pub(in crate::desktop) fn check_replay(
    outgoing: &Outgoing,
    current_identity: &Identity,
    now_ms: u64,
) -> ReplayCheck {
    check_replay_parts(
        &outgoing.request_id,
        Some(&outgoing.origin),
        Some(current_identity),
        now_ms,
    )
}

/// Basename-only label for a dropped/attached image; never returns a full path.
pub(in crate::desktop) fn image_label(path: Option<&Path>) -> String {
    path.and_then(|p| p.file_name())
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.contains(['/', '\\']))
        .map_or_else(|| "pasted image".to_owned(), ToOwned::to_owned)
}

/// Format a user-facing notice naming dropped images that cannot be recovered.
pub(in crate::desktop) fn dropped_images_notice(labels: &[String]) -> Option<String> {
    if labels.is_empty() {
        return None;
    }
    let listed = labels.join(", ");
    Some(if labels.len() == 1 {
        format!("Image was not recovered and must be re-attached: {listed}.")
    } else {
        format!("Images were not recovered and must be re-attached: {listed}.")
    })
}

#[derive(Deserialize, Serialize)]
struct ProfileFile {
    version: u32,
    profile_id: String,
    #[serde(default)]
    entries: BTreeMap<String, Record>,
}

#[derive(Default)]
struct ProfileState {
    loaded: bool,
    dirty: bool,
    /// True when an existing file on disk could not be read/parsed or had an
    /// unknown schema version/profile ID. Refuses overwrites while set.
    corrupt_on_disk: bool,
    /// SHA-256 of the raw bytes last loaded from or written to disk (`None`
    /// when the file did not exist). Used to detect concurrent modification.
    disk_fingerprint: Option<[u8; 32]>,
    /// Strictly monotonic per-profile generation counter so clearing and
    /// retyping a key never reuses an earlier `edit_gen`.
    next_gen: u64,
    debounce_gen: u64,
    timer_scheduled: bool,
    entries: BTreeMap<String, Record>,
}

struct Store {
    dir_override: Option<PathBuf>,
    profiles: HashMap<String, ProfileState>,
}

impl Store {
    fn new() -> Self {
        Self {
            dir_override: None,
            profiles: HashMap::new(),
        }
    }

    #[cfg(test)]
    fn with_dir(dir: PathBuf) -> Self {
        Self {
            dir_override: Some(dir),
            profiles: HashMap::new(),
        }
    }

    fn base_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = &self.dir_override {
            return Some(dir.clone());
        }
        super::settings::path().map(|path| path.with_file_name(DIR))
    }

    fn file_path(&self, profile_id: &str) -> Option<PathBuf> {
        if profile_id.is_empty() {
            return None;
        }
        Some(self.base_dir()?.join(profile_filename(profile_id)))
    }

    fn ensure_loaded(&mut self, profile_id: &str) -> &mut ProfileState {
        let path = self.file_path(profile_id);
        let state = self.profiles.entry(profile_id.to_owned()).or_default();
        if state.loaded {
            return state;
        }
        state.loaded = true;
        if let Some(path) = path {
            match std::fs::read(&path) {
                Ok(bytes) => {
                    match serde_json::from_slice::<ProfileFile>(&bytes) {
                        Ok(mut file)
                            if file.version == SCHEMA_VERSION && file.profile_id == profile_id =>
                        {
                            let mut max_gen = 0u64;
                            // Any outgoing send found on disk after a restart that was not
                            // definitively refused had no confirmed outcome before exit and
                            // must be treated as "may have been sent".
                            for record in file.entries.values_mut() {
                                max_gen = max_gen.max(record.edit_gen);
                                if let Some(outgoing) = &mut record.outgoing
                                    && outgoing.refused_reason.is_none()
                                {
                                    outgoing.was_uncertain = true;
                                }
                            }
                            file.entries.retain(|_, record| !record.is_empty());
                            state.next_gen = max_gen;
                            state.entries = file.entries;
                            state.disk_fingerprint = Some(sha256_bytes(&bytes));
                        }
                        _ => {
                            tracing::warn!(
                                event = "drafts_unreadable_or_unknown_schema",
                                "Existing drafts file is unreadable or uses an unsupported schema; refusing to overwrite"
                            );
                            state.corrupt_on_disk = true;
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    state.disk_fingerprint = None;
                }
                Err(error) => {
                    tracing::warn!(
                        event = "drafts_read_failed",
                        %error,
                        "Could not read existing drafts file; refusing to overwrite"
                    );
                    state.corrupt_on_disk = true;
                }
            }
        }
        state
    }

    fn get(&mut self, profile_id: &str, key: &DraftKey) -> Option<Record> {
        if profile_id.is_empty() {
            return None;
        }
        self.ensure_loaded(profile_id)
            .entries
            .get(&key.storage_key())
            .cloned()
    }

    fn entries_with_prefix(&mut self, profile_id: &str, prefix: &str) -> Vec<(String, Record)> {
        if profile_id.is_empty() {
            return Vec::new();
        }
        self.ensure_loaded(profile_id)
            .entries
            .iter()
            .filter_map(|(k, v)| {
                k.strip_prefix(prefix)
                    .map(|suffix| (suffix.to_owned(), v.clone()))
            })
            .collect()
    }

    /// Count unsent drafts and uncertain/in-flight sends for `profile_id`.
    /// A sent `DecisionBatch` counts only its answers without a note: each
    /// note keeps its own record until confirmed accepted.
    fn unsent_count(&mut self, profile_id: &str) -> usize {
        if profile_id.is_empty() {
            return 0;
        }
        let entries = &self.ensure_loaded(profile_id).entries;
        entries
            .values()
            .map(
                |record| match record.outgoing.as_ref().map(|o| &o.payload) {
                    Some(OutgoingPayload::DecisionBatch { answers }) => answers
                        .iter()
                        .filter(|answer| {
                            let note = DraftKey::DecisionNote {
                                decision_id: answer.decision_id.clone(),
                            };
                            !entries.contains_key(&note.storage_key())
                        })
                        .count(),
                    outgoing => usize::from(record.draft.is_some() || outgoing.is_some()),
                },
            )
            .sum()
    }

    /// Save or clear editable draft text for `key`. Returns `(edit_gen, needs_timer)`.
    fn set_draft(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        draft: Option<DraftData>,
    ) -> (u64, bool) {
        if profile_id.is_empty() {
            return (0, false);
        }
        let draft = draft.filter(DraftData::is_persistable);
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        let (edit_gen, changed) = match draft {
            Some(data) => {
                if state
                    .entries
                    .get(&storage_key)
                    .is_some_and(|record| record.draft.as_ref() == Some(&data))
                {
                    (state.entries[&storage_key].edit_gen, false)
                } else {
                    state.next_gen = state.next_gen.saturating_add(1);
                    let next_gen = state.next_gen;
                    let record = state.entries.entry(storage_key).or_default();
                    record.edit_gen = next_gen;
                    record.draft = Some(data);
                    (next_gen, true)
                }
            }
            None => {
                if let Some(record) = state.entries.get_mut(&storage_key) {
                    let had = record.draft.take().is_some() || record.prior_may_have_arrived;
                    record.prior_may_have_arrived = false;
                    let edit_gen = if had {
                        state.next_gen = state.next_gen.saturating_add(1);
                        record.edit_gen = state.next_gen;
                        state.next_gen
                    } else {
                        record.edit_gen
                    };
                    if record.is_empty() {
                        state.entries.remove(&storage_key);
                    }
                    (edit_gen, had)
                } else {
                    (0, false)
                }
            }
        };
        if !changed {
            return (edit_gen, false);
        }
        state.dirty = true;
        state.debounce_gen = state.debounce_gen.saturating_add(1);
        let needs_timer = !state.timer_scheduled;
        state.timer_scheduled = true;
        (edit_gen, needs_timer)
    }

    /// Update an existing draft's metadata/text ONLY when `record.draft` is
    /// still present at `expected_gen` and `draft` is persistable. Never clears
    /// or overwrites a newer edit from another pane.
    fn set_draft_if_gen(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        expected_gen: u64,
        draft: DraftData,
    ) -> Option<(u64, bool)> {
        if profile_id.is_empty() || !draft.is_persistable() {
            return None;
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        let matches = state
            .entries
            .get(&storage_key)
            .is_some_and(|r| r.draft.is_some() && r.edit_gen == expected_gen);
        if !matches {
            return None;
        }
        if state.entries[&storage_key].draft.as_ref() == Some(&draft) {
            return Some((expected_gen, false));
        }
        state.next_gen = state.next_gen.saturating_add(1);
        let next_gen = state.next_gen;
        let record = state.entries.get_mut(&storage_key)?;
        record.edit_gen = next_gen;
        record.draft = Some(draft);
        state.dirty = true;
        state.debounce_gen = state.debounce_gen.saturating_add(1);
        let needs_timer = !state.timer_scheduled;
        state.timer_scheduled = true;
        Some((next_gen, needs_timer))
    }

    /// Explicitly clear `key`'s draft ONLY when its current `edit_gen` matches
    /// `expected_gen`, so a stale pane with an empty field cannot erase another
    /// pane's newer draft.
    fn clear_draft_if_gen(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        expected_gen: u64,
    ) -> Option<(u64, bool)> {
        if profile_id.is_empty() {
            return None;
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        let matches = state
            .entries
            .get(&storage_key)
            .is_some_and(|r| r.edit_gen == expected_gen);
        if !matches {
            return None;
        }
        let record = state.entries.get_mut(&storage_key)?;
        let had = record.draft.take().is_some() || record.prior_may_have_arrived;
        record.prior_may_have_arrived = false;
        if !had {
            return Some((record.edit_gen, false));
        }
        state.next_gen = state.next_gen.saturating_add(1);
        let next_gen = state.next_gen;
        record.edit_gen = next_gen;
        if record.is_empty() {
            state.entries.remove(&storage_key);
        }
        state.dirty = true;
        state.debounce_gen = state.debounce_gen.saturating_add(1);
        let needs_timer = !state.timer_scheduled;
        state.timer_scheduled = true;
        Some((next_gen, needs_timer))
    }

    /// Replace an uncertain outgoing record (matching `expected_request_id`)
    /// with a freshly edited draft and record that the prior attempt may have
    /// arrived. Refuses if the matching outgoing no longer exists or a newer
    /// draft already exists at `key`.
    fn edit_uncertain(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        expected_request_id: &str,
        draft: DraftData,
    ) -> Result<(u64, bool), &'static str> {
        if profile_id.is_empty() {
            return Ok((0, false));
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        let Some(existing) = state.entries.get(&storage_key) else {
            return Err("That unconfirmed submission is no longer present.");
        };
        if !existing
            .outgoing
            .as_ref()
            .is_some_and(|o| o.request_id == expected_request_id && o.refused_reason.is_none())
        {
            return Err("A newer submission for this draft is already pending or unconfirmed.");
        }
        if existing.draft.is_some() {
            return Err("A newer draft already exists; clear or send it first.");
        }
        state.next_gen = state.next_gen.saturating_add(1);
        let next_gen = state.next_gen;
        let record = state.entries.entry(storage_key).or_default();
        record.edit_gen = next_gen;
        record.outgoing = None;
        record.prior_may_have_arrived = true;
        record.draft = draft.is_persistable().then_some(draft);
        state.dirty = true;
        state.debounce_gen = state.debounce_gen.saturating_add(1);
        let needs_timer = !state.timer_scheduled;
        state.timer_scheduled = true;
        Ok((next_gen, needs_timer))
    }

    /// Record an outgoing submission before network dispatch. Refuses to
    /// overwrite an existing in-flight, uncertain, or unresolved refused
    /// submission with a different request ID (including from another window).
    /// Allows an exact retry of the same `request_id`, or — when
    /// `replace_refused_id` is `Some(id)` — atomically replacing ONLY an
    /// existing refused outgoing slot whose `request_id == id` (rejecting
    /// missing or already-replaced slots so two panes cannot double-retry).
    fn mark_outgoing(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        mut outgoing: Outgoing,
        clear_draft_gen: Option<u64>,
        replace_refused_id: Option<&str>,
    ) -> Result<(), &'static str> {
        if profile_id.is_empty() {
            return Ok(());
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        if let Some(expected_refused) = replace_refused_id {
            let matches = state
                .entries
                .get(&storage_key)
                .and_then(|r| r.outgoing.as_ref())
                .is_some_and(|existing| {
                    existing.refused_reason.is_some() && existing.request_id == expected_refused
                });
            if !matches {
                return Err("That refused message was already retried or discarded.");
            }
        } else if let Some(existing) = state
            .entries
            .get(&storage_key)
            .and_then(|r| r.outgoing.as_ref())
        {
            if existing.refused_reason.is_some() {
                return Err(
                    "A previous message was not sent. Retry or discard it before sending a new one.",
                );
            }
            if existing.request_id != outgoing.request_id {
                return Err(
                    "An earlier submission for this draft is still pending or unconfirmed.",
                );
            }
            if existing.replay_conflicted {
                return Err(
                    "Agent Interface Core reported a conflict on this request ID. Edit as new or discard before sending again.",
                );
            }
            outgoing.was_uncertain |= existing.was_uncertain;
        }
        let record = state.entries.entry(storage_key).or_default();
        outgoing.refused_reason = None;
        if clear_draft_gen.is_some_and(|g| record.edit_gen == g) {
            record.draft = None;
        }
        record.outgoing = Some(outgoing);
        state.dirty = true;
        Ok(())
    }

    /// Update the exact payload of an already-marked outgoing request on the
    /// worker before flushing to disk and dispatching the HTTP POST.
    fn update_outgoing_payload(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        request_id: &str,
        payload: OutgoingPayload,
    ) {
        if profile_id.is_empty() {
            return;
        }
        let state = self.ensure_loaded(profile_id);
        if let Some(record) = state.entries.get_mut(&key.storage_key())
            && let Some(outgoing) = &mut record.outgoing
            && outgoing.request_id == request_id
        {
            outgoing.payload = payload;
            state.dirty = true;
        }
    }

    /// Settle a confirmed `Accepted` response directly against the shared store.
    /// Linked draft clears are gated on `outgoing.request_id == request_id` and
    /// each linked draft's `edit_gen` matching the submitted generation.
    fn settle_accepted(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        request_id: &str,
        clear_draft_gens: &[(DraftKey, u64)],
    ) {
        if profile_id.is_empty() {
            return;
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        let Some(record) = state.entries.get_mut(&storage_key) else {
            return;
        };
        if !record
            .outgoing
            .as_ref()
            .is_some_and(|o| o.request_id == request_id)
        {
            return;
        }
        record.outgoing = None;
        record.prior_may_have_arrived = false;
        if record.is_empty() {
            state.entries.remove(&storage_key);
        }
        for (draft_key, expected_gen) in clear_draft_gens {
            let dk = draft_key.storage_key();
            if let Some(record) = state.entries.get_mut(&dk)
                && record.edit_gen == *expected_gen
                && record.draft.take().is_some()
            {
                record.prior_may_have_arrived = false;
                if record.is_empty() {
                    state.entries.remove(&dk);
                }
            }
        }
        state.dirty = true;
    }

    /// Settle an explicit refusal (`Refused` / fresh `Conflict` / upload or
    /// pre-send persist error). If the outgoing request was already uncertain
    /// (`was_uncertain == true`), the refusal cannot prove the earlier attempt
    /// failed and the uncertain record is preserved unchanged. When a newer
    /// editable draft already exists and `refused_reason` is provided, keeps
    /// the single refused submission in the outgoing slot alongside that newer
    /// draft (never marked uncertain). Otherwise restores `restore_draft_if_empty`
    /// into the empty draft slot and returns its new `edit_gen`.
    fn settle_refused(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        request_id: &str,
        restore_draft_if_empty: Option<DraftData>,
        refused_reason: Option<&str>,
    ) -> RefusalSettlement {
        if profile_id.is_empty() {
            return RefusalSettlement::Cleared;
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        let should_clear = state
            .entries
            .get(&storage_key)
            .and_then(|record| record.outgoing.as_ref())
            .is_some_and(|outgoing| outgoing.request_id == request_id && !outgoing.was_uncertain);
        if !should_clear {
            return RefusalSettlement::Cleared;
        }
        let has_newer_draft = state
            .entries
            .get(&storage_key)
            .is_some_and(|record| record.draft.is_some());
        if has_newer_draft && let Some(reason) = refused_reason {
            if let Some(record) = state.entries.get_mut(&storage_key)
                && let Some(outgoing) = &mut record.outgoing
            {
                outgoing.was_uncertain = false;
                outgoing.refused_reason = Some(reason.to_owned());
                state.dirty = true;
                return RefusalSettlement::KeptRefusedOutgoing;
            }
            return RefusalSettlement::Cleared;
        }
        let restored = restore_draft_if_empty.filter(DraftData::is_persistable);
        let next_gen = if !has_newer_draft && restored.is_some() {
            state.next_gen = state.next_gen.saturating_add(1);
            Some(state.next_gen)
        } else {
            None
        };
        let mut outcome = RefusalSettlement::Cleared;
        if let Some(record) = state.entries.get_mut(&storage_key) {
            record.outgoing = None;
            if let (Some(g), Some(draft)) = (next_gen, restored)
                && record.draft.is_none()
            {
                record.edit_gen = g;
                record.draft = Some(draft);
                outcome = RefusalSettlement::RestoredDraft(g);
            }
            if record.is_empty() {
                state.entries.remove(&storage_key);
            }
            state.dirty = true;
        }
        outcome
    }

    /// Mark an outgoing submission as conflicted after prior uncertainty:
    /// keeps the outgoing text and "may have been sent" across restart while
    /// blocking any further retry of the same request ID.
    fn settle_conflict_after_uncertain(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        request_id: &str,
    ) {
        if profile_id.is_empty() {
            return;
        }
        let state = self.ensure_loaded(profile_id);
        if let Some(record) = state.entries.get_mut(&key.storage_key())
            && let Some(outgoing) = &mut record.outgoing
            && outgoing.request_id == request_id
        {
            outgoing.was_uncertain = true;
            outgoing.replay_conflicted = true;
            state.dirty = true;
        }
    }

    /// Mark an outgoing submission as uncertain (`Unknown` or `AlreadyPending`).
    fn settle_uncertain(&mut self, profile_id: &str, key: &DraftKey, request_id: &str) {
        if profile_id.is_empty() {
            return;
        }
        let state = self.ensure_loaded(profile_id);
        if let Some(record) = state.entries.get_mut(&key.storage_key())
            && let Some(outgoing) = &mut record.outgoing
            && outgoing.request_id == request_id
        {
            outgoing.was_uncertain = true;
            state.dirty = true;
        }
    }

    /// Explicitly clear an outgoing submission (user clicked Discard, Dismiss,
    /// or Change answers). For any key in `mark_prior_keys` that still retains
    /// a draft, records `prior_may_have_arrived = true` so the warning persists
    /// across restart and edits until explicitly cleared or accepted.
    fn clear_outgoing(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        request_id: Option<&str>,
        mark_prior_keys: &[DraftKey],
    ) {
        if profile_id.is_empty() {
            return;
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        let Some(record) = state.entries.get_mut(&storage_key) else {
            return;
        };
        let matches = request_id
            .is_none_or(|id| record.outgoing.as_ref().is_some_and(|o| o.request_id == id));
        if !matches || record.outgoing.take().is_none() {
            return;
        }
        if record.is_empty() {
            state.entries.remove(&storage_key);
        }
        for mark_key in mark_prior_keys {
            if let Some(record) = state.entries.get_mut(&mark_key.storage_key())
                && record.draft.is_some()
            {
                record.prior_may_have_arrived = true;
            }
        }
        state.dirty = true;
    }

    /// Prepare an atomic write snapshot for `profile_id` if dirty (or if
    /// `force` is true and a pre-send flush must confirm durability). When
    /// `verify_outgoing` is set, fails closed if the matching outgoing record
    /// is absent or changed. Refuses to overwrite a corrupt/unknown-schema file.
    fn take_write_snapshot(
        &mut self,
        profile_id: &str,
        clear_timer: bool,
        force: bool,
        verify_outgoing: Option<(&DraftKey, &str, &OutgoingPayload)>,
    ) -> Result<Option<WriteSnapshot>, std::io::Error> {
        let Some(path) = self.file_path(profile_id) else {
            return Err(std::io::Error::other("no drafts path for profile"));
        };
        let Some(state) = self.profiles.get_mut(profile_id) else {
            return if verify_outgoing.is_some() {
                Err(std::io::Error::other("profile drafts state not loaded"))
            } else {
                Ok(None)
            };
        };
        if clear_timer {
            state.timer_scheduled = false;
        }
        if state.corrupt_on_disk {
            state.dirty = true;
            return Err(std::io::Error::other(
                "existing drafts file is unreadable or unsupported schema",
            ));
        }
        if let Some((key, expected_id, expected_payload)) = verify_outgoing {
            let valid = state
                .entries
                .get(&key.storage_key())
                .and_then(|r| r.outgoing.as_ref())
                .is_some_and(|o| {
                    o.request_id == expected_id
                        && o.refused_reason.is_none()
                        && &o.payload == expected_payload
                });
            if !valid {
                return Err(std::io::Error::other(
                    "outgoing submission changed or was cleared before send",
                ));
            }
        }
        if !state.dirty && !force {
            return Ok(None);
        }
        state.dirty = false;
        let expected_fp = state.disk_fingerprint;
        let payload = if state.entries.is_empty() {
            None
        } else {
            let file = ProfileFile {
                version: SCHEMA_VERSION,
                profile_id: profile_id.to_owned(),
                entries: state.entries.clone(),
            };
            match serde_json::to_vec(&file) {
                Ok(bytes) => Some(bytes),
                Err(error) => {
                    state.dirty = true;
                    tracing::warn!(event = "drafts_serialize_failed", %error, "Could not serialize drafts");
                    return Err(std::io::Error::other(error));
                }
            }
        };
        Ok(Some(WriteSnapshot {
            path,
            expected_fp,
            payload,
        }))
    }

    fn set_disk_fingerprint(&mut self, profile_id: &str, fp: Option<[u8; 32]>) {
        if let Some(state) = self.profiles.get_mut(profile_id) {
            state.disk_fingerprint = fp;
        }
    }

    fn dirty_profiles(&self) -> Vec<String> {
        self.profiles
            .iter()
            .filter(|(_, state)| state.dirty)
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn mark_dirty(&mut self, profile_id: &str) {
        if let Some(state) = self.profiles.get_mut(profile_id) {
            state.dirty = true;
        }
    }

    #[cfg(test)]
    fn reload_profile(&mut self, profile_id: &str) {
        self.profiles.remove(profile_id);
    }
}

struct WriteSnapshot {
    path: PathBuf,
    expected_fp: Option<[u8; 32]>,
    payload: Option<Vec<u8>>,
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// Acquire a brief advisory exclusive lock on `directory` using the OS file
/// lock (automatically released by the kernel on crash, with no marker path).
fn lock_directory(directory: &Path) -> std::io::Result<std::fs::File> {
    ensure_private_dir(directory)?;
    let file = std::fs::File::open(directory)?;
    let until = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(std::io::Error::other("another copy of the app is saving"));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
    }
}

fn read_disk_fingerprint(path: &Path) -> std::io::Result<Option<[u8; 32]>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(sha256_bytes(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Deterministic, path-safe per-profile filename (`<sha256-hex>.json`).
fn profile_filename(profile_id: &str) -> String {
    let digest = Sha256::digest(profile_id.as_bytes());
    let mut name = String::with_capacity(64 + 5);
    for byte in digest {
        let _ = write!(&mut name, "{byte:02x}");
    }
    name.push_str(".json");
    name
}

/// Write `payload` atomically to `path` with mode `0600` inside a `0700`
/// directory using `tempfile::NamedTempFile`, or remove `path` when `None`.
fn write_profile_file(path: &Path, payload: Option<&[u8]>) -> std::io::Result<()> {
    let Some(bytes) = payload else {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
    };
    let directory = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no drafts directory"))?;
    ensure_private_dir(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| {
        tracing::warn!(event = "drafts_save_failed", error = %error.error, "Could not save local drafts");
        error.error
    })?;
    Ok(())
}

fn ensure_private_dir(directory: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !directory.exists() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory)?;
        }
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(directory)
    }
}

/// Lock ordering: ALWAYS acquire `WRITE_LOCK` before `STORE` (never `STORE`
/// before `WRITE_LOCK`). UI-thread calls touch only `STORE`.
static WRITE_LOCK: Mutex<()> = Mutex::new(());
static STORE: LazyLock<Mutex<Store>> = LazyLock::new(|| Mutex::new(Store::new()));

fn lock_store() -> std::sync::MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn flush_profile_under_write_lock(
    store: &Mutex<Store>,
    profile_id: &str,
    clear_timer: bool,
    force: bool,
    verify_outgoing: Option<(&DraftKey, &str, &OutgoingPayload)>,
) -> std::io::Result<()> {
    let snapshot = store
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take_write_snapshot(profile_id, clear_timer, force, verify_outgoing)?;
    let Some(WriteSnapshot {
        path,
        expected_fp,
        payload,
    }) = snapshot
    else {
        return Ok(());
    };
    let result = (|| -> std::io::Result<()> {
        let directory = path
            .parent()
            .ok_or_else(|| std::io::Error::other("no drafts directory"))?;
        let _dir_lock = lock_directory(directory)?;
        let current_fp = read_disk_fingerprint(&path)?;
        if current_fp != expected_fp {
            tracing::warn!(
                event = "drafts_concurrent_write_detected",
                "Drafts file changed on disk by another instance; refusing to overwrite"
            );
            return Err(std::io::Error::other(
                "drafts file changed on disk by another instance",
            ));
        }
        write_profile_file(&path, payload.as_deref())
    })();
    let mut guard = store.lock().unwrap_or_else(|poison| poison.into_inner());
    match result {
        Ok(()) => {
            guard.set_disk_fingerprint(profile_id, payload.as_deref().map(sha256_bytes));
            Ok(())
        }
        Err(error) => {
            guard.mark_dirty(profile_id);
            Err(error)
        }
    }
}

fn flush_profile_with(
    store: &Mutex<Store>,
    profile_id: &str,
    clear_timer: bool,
    force: bool,
    verify_outgoing: Option<(&DraftKey, &str, &OutgoingPayload)>,
) -> std::io::Result<()> {
    let _write = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    flush_profile_under_write_lock(store, profile_id, clear_timer, force, verify_outgoing)
}

/// Count of unsent drafts and uncertain/in-flight sends for `profile_id`, or
/// `None` when its saved drafts could not be read and the number isn't known.
pub(in crate::desktop) fn unsent_count(profile_id: &str) -> Option<usize> {
    let mut store = lock_store();
    let count = store.unsent_count(profile_id);
    let unreadable = store
        .profiles
        .get(profile_id)
        .is_some_and(|state| state.corrupt_on_disk);
    (!unreadable).then_some(count)
}

/// Read the current persisted record for `(profile_id, key)`.
pub(in crate::desktop) fn get(profile_id: &str, key: &DraftKey) -> Option<Record> {
    lock_store().get(profile_id, key)
}

/// Read all persisted decision-note drafts for `profile_id`, returning
/// `(decision_id, Record)` pairs.
pub(in crate::desktop) fn decision_notes(profile_id: &str) -> Vec<(String, Record)> {
    lock_store().entries_with_prefix(profile_id, DraftKey::DECISION_NOTE_PREFIX)
}

/// Update editable draft text in memory and schedule a ~400ms debounced write
/// on GPUI's background executor. Returns the new per-key `edit_gen`.
pub(in crate::desktop) fn save_draft(
    profile_id: &str,
    key: &DraftKey,
    draft: Option<DraftData>,
    cx: &mut gpui::App,
) -> u64 {
    let (edit_gen, needs_timer) = lock_store().set_draft(profile_id, key, draft);
    if needs_timer {
        schedule_debounced_flush(profile_id.to_owned(), cx);
    }
    edit_gen
}

/// Update editable draft metadata/text ONLY if `key` currently holds a draft at
/// `expected_gen`. Returns the new `edit_gen` if updated, `None` if stale/empty.
pub(in crate::desktop) fn save_draft_if_gen(
    profile_id: &str,
    key: &DraftKey,
    expected_gen: u64,
    draft: DraftData,
    cx: &mut gpui::App,
) -> Option<u64> {
    let (edit_gen, needs_timer) =
        lock_store().set_draft_if_gen(profile_id, key, expected_gen, draft)?;
    if needs_timer {
        schedule_debounced_flush(profile_id.to_owned(), cx);
    }
    Some(edit_gen)
}

/// Explicitly clear `key`'s draft ONLY when its `edit_gen` matches `expected_gen`.
pub(in crate::desktop) fn clear_draft_if_gen(
    profile_id: &str,
    key: &DraftKey,
    expected_gen: u64,
    cx: &mut gpui::App,
) -> Option<u64> {
    let (edit_gen, needs_timer) = lock_store().clear_draft_if_gen(profile_id, key, expected_gen)?;
    if needs_timer {
        schedule_debounced_flush(profile_id.to_owned(), cx);
    }
    Some(edit_gen)
}

/// Transition an uncertain outgoing send (matching `expected_request_id`) into
/// a freshly edited draft (marking `prior_may_have_arrived = true`) and
/// schedule a debounced write.
pub(in crate::desktop) fn edit_uncertain(
    profile_id: &str,
    key: &DraftKey,
    expected_request_id: &str,
    draft: DraftData,
    cx: &mut gpui::App,
) -> Result<u64, &'static str> {
    let (edit_gen, needs_timer) =
        lock_store().edit_uncertain(profile_id, key, expected_request_id, draft)?;
    if needs_timer {
        schedule_debounced_flush(profile_id.to_owned(), cx);
    }
    Ok(edit_gen)
}

fn schedule_debounced_flush(profile_id: String, cx: &mut gpui::App) {
    let executor = cx.background_executor().clone();
    let timer = executor.clone();
    executor
        .spawn(async move {
            loop {
                let before = lock_store()
                    .profiles
                    .get(&profile_id)
                    .map_or(0, |state| state.debounce_gen);
                timer.timer(SAVE_AFTER).await;
                let still_typing = lock_store()
                    .profiles
                    .get(&profile_id)
                    .is_some_and(|state| state.debounce_gen != before);
                if still_typing {
                    continue;
                }
                let _ = flush_profile_with(&STORE, &profile_id, true, false, None);
                break;
            }
        })
        .detach();
}

/// Mark an outgoing submission in memory on the UI thread; the worker MUST
/// then call [`persist_before_send`] before dispatching over the network.
pub(in crate::desktop) fn mark_outgoing(
    profile_id: &str,
    key: &DraftKey,
    outgoing: Outgoing,
    clear_draft_gen: Option<u64>,
) -> Result<(), &'static str> {
    lock_store().mark_outgoing(profile_id, key, outgoing, clear_draft_gen, None)
}

/// Mark a retry of a persisted refused submission (matching
/// `replace_refused_id`) with a fresh request ID while preserving any newer
/// editable draft at `key`.
pub(in crate::desktop) fn mark_outgoing_replacing_refused(
    profile_id: &str,
    key: &DraftKey,
    outgoing: Outgoing,
    clear_draft_gen: Option<u64>,
    replace_refused_id: Option<&str>,
) -> Result<(), &'static str> {
    lock_store().mark_outgoing(
        profile_id,
        key,
        outgoing,
        clear_draft_gen,
        replace_refused_id,
    )
}

/// Update an in-flight outgoing submission's exact payload on the worker right
/// before [`persist_before_send`] and HTTP dispatch.
pub(in crate::desktop) fn update_outgoing_payload(
    profile_id: &str,
    key: &DraftKey,
    request_id: &str,
    payload: OutgoingPayload,
) {
    lock_store().update_outgoing_payload(profile_id, key, request_id, payload);
}

/// Verify that `(key, expected_request_id, expected_payload)` is still the
/// active outgoing submission under the write lock and durably persist
/// `profile_id`'s drafts file BEFORE network dispatch. Callers MUST abort POST
/// if this returns `Err`.
pub(in crate::desktop) fn persist_before_send(
    profile_id: &str,
    key: &DraftKey,
    expected_request_id: &str,
    expected_payload: &OutgoingPayload,
) -> std::io::Result<()> {
    flush_profile_with(
        &STORE,
        profile_id,
        false,
        true,
        Some((key, expected_request_id, expected_payload)),
    )
}

/// Why a send stopped when [`persist_before_send`] failed. After an unknown
/// outcome (`uncertain`) only this retry is known not to have gone.
pub(in crate::desktop) fn not_saved(uncertain: bool) -> &'static str {
    if uncertain {
        "Could not save recovery state, so it was not sent again. The earlier attempt may have arrived."
    } else {
        "Could not save recovery state before sending. Nothing was sent."
    }
}

/// Settle a confirmed `Accepted` response directly against the shared store
/// and flush synchronously on the worker (independent of weak view updates).
pub(in crate::desktop) fn settle_accepted_on_worker(
    profile_id: &str,
    key: &DraftKey,
    request_id: &str,
    clear_draft_gens: &[(DraftKey, u64)],
) {
    lock_store().settle_accepted(profile_id, key, request_id, clear_draft_gens);
    let _ = flush_profile_with(&STORE, profile_id, false, false, None);
}

/// Settle a refusal directly against the shared store and flush synchronously
/// on the worker. Never clears an already-uncertain entry. When a newer draft
/// already exists and `refused_reason` is `Some`, keeps the single refused
/// submission in the outgoing slot alongside the newer draft.
pub(in crate::desktop) fn settle_refused_on_worker(
    profile_id: &str,
    key: &DraftKey,
    request_id: &str,
    restore_draft_if_empty: Option<DraftData>,
    refused_reason: Option<&str>,
) -> RefusalSettlement {
    let settlement = lock_store().settle_refused(
        profile_id,
        key,
        request_id,
        restore_draft_if_empty,
        refused_reason,
    );
    let _ = flush_profile_with(&STORE, profile_id, false, false, None);
    settlement
}

/// Mark an outgoing submission as conflicted after prior uncertainty, keeping
/// text and "may have been sent" across restart while blocking same-ID retry.
pub(in crate::desktop) fn settle_conflict_after_uncertain_on_worker(
    profile_id: &str,
    key: &DraftKey,
    request_id: &str,
) {
    lock_store().settle_conflict_after_uncertain(profile_id, key, request_id);
    let _ = flush_profile_with(&STORE, profile_id, false, false, None);
}

/// Settle an `Unknown` or `AlreadyPending` outcome directly against the shared
/// store and flush synchronously on the worker.
pub(in crate::desktop) fn settle_uncertain_on_worker(
    profile_id: &str,
    key: &DraftKey,
    request_id: &str,
) {
    lock_store().settle_uncertain(profile_id, key, request_id);
    let _ = flush_profile_with(&STORE, profile_id, false, false, None);
}

/// Explicitly clear an outgoing submission (user dismissed/discarded/released)
/// and flush asynchronously on a background worker. Any key in `mark_prior_keys`
/// that still retains a draft is marked `prior_may_have_arrived = true`.
pub(in crate::desktop) fn clear_outgoing_keeping_warning(
    profile_id: &str,
    key: &DraftKey,
    request_id: Option<&str>,
    mark_prior_keys: &[DraftKey],
    cx: &mut gpui::App,
) {
    lock_store().clear_outgoing(profile_id, key, request_id, mark_prior_keys);
    let profile_id = profile_id.to_owned();
    cx.background_executor()
        .spawn(async move {
            let _ = flush_profile_with(&STORE, &profile_id, false, false, None);
        })
        .detach();
}

/// Explicitly clear an outgoing submission without marking any draft warning.
pub(in crate::desktop) fn clear_outgoing(
    profile_id: &str,
    key: &DraftKey,
    request_id: Option<&str>,
    cx: &mut gpui::App,
) {
    clear_outgoing_keeping_warning(profile_id, key, request_id, &[], cx);
}

/// Schedule a background flush of all dirty profiles (for pane/tab/window close).
pub(in crate::desktop) fn flush_in_background(cx: &gpui::App) {
    let dirty = lock_store().dirty_profiles();
    if dirty.is_empty() {
        return;
    }
    cx.background_executor()
        .spawn(async move {
            for profile_id in dirty {
                let _ = flush_profile_with(&STORE, &profile_id, false, false, None);
            }
        })
        .detach();
}

/// Synchronously flush every dirty profile on app quit and wait for any
/// in-flight background write holding `WRITE_LOCK` to finish.
pub(in crate::desktop) fn flush_all() {
    let _write = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let dirty = lock_store().dirty_profiles();
    for profile_id in dirty {
        let _ = flush_profile_under_write_lock(&STORE, &profile_id, false, false, None);
    }
}

#[cfg(test)]
pub(in crate::desktop) fn profile_file_path_for_test(profile_id: &str) -> Option<PathBuf> {
    lock_store().file_path(profile_id)
}

#[cfg(test)]
pub(in crate::desktop) fn reload_profile_for_test(profile_id: &str) {
    let _ = flush_profile_with(&STORE, profile_id, false, false, None);
    lock_store().reload_profile(profile_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(profile_id: &str, install: &str, lifecycle: &str) -> Identity {
        Identity {
            profile_id: profile_id.into(),
            installation_id: install.into(),
            lifecycle_id: lifecycle.into(),
        }
    }

    fn make_v7(timestamp_ms: u64) -> String {
        format!("{timestamp_ms:012x}70008000000000000000")
    }

    fn doc_key(id: &str) -> DraftKey {
        DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: id.into(),
        })
    }

    fn doc_draft(text: &str, rev: &str, dropped_images: Vec<String>) -> DraftData {
        DraftData::Discussion {
            text: text.into(),
            revision_id: Some(rev.into()),
            revision_label: Some(format!("rev #{rev}")),
            recipient: None,
            dropped_images,
        }
    }

    fn doc_outgoing(request_id: &str, origin: &Identity, id: &str, text: &str) -> Outgoing {
        Outgoing {
            request_id: request_id.into(),
            origin: Origin::from_identity(origin),
            was_uncertain: false,
            replay_conflicted: false,
            refused_reason: None,
            payload: OutgoingPayload::StoredConversation {
                artifact_kind: Kind::Document,
                artifact_id: id.into(),
                text: text.into(),
                recipient: None,
                anchor: None,
                anchor_label: Some("rev #1".into()),
                attachments: Vec::new(),
                uploaded_image_labels: Vec::new(),
                dropped_images: Vec::new(),
            },
        }
    }

    fn flush_store_checked(
        store: &Mutex<Store>,
        profile_id: &str,
        verify: Option<(&DraftKey, &str, &OutgoingPayload)>,
    ) -> std::io::Result<()> {
        flush_profile_with(store, profile_id, true, verify.is_some(), verify)
    }

    fn flush_store(store: &mut Store, profile_id: &str) {
        if let Some(WriteSnapshot {
            path,
            expected_fp,
            payload,
        }) = store
            .take_write_snapshot(profile_id, true, false, None)
            .unwrap()
        {
            assert_eq!(read_disk_fingerprint(&path).unwrap(), expected_fp);
            write_profile_file(&path, payload.as_deref()).expect("write profile drafts");
            store.set_disk_fingerprint(profile_id, payload.as_deref().map(sha256_bytes));
        }
    }

    #[test]
    fn atomic_0600_mode_and_two_profiles_isolated() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drafts_dir = dir.path().join("drafts");
        let mut store = Store::with_dir(drafts_dir.clone());
        let key = doc_key("doc-1");

        store.set_draft(
            "profile-alpha",
            &key,
            Some(doc_draft("alpha draft", "12", vec!["diagram.png".into()])),
        );
        store.set_draft(
            "profile-beta",
            &key,
            Some(doc_draft("beta draft", "3", Vec::new())),
        );
        flush_store(&mut store, "profile-alpha");
        flush_store(&mut store, "profile-beta");

        let alpha_path = store.file_path("profile-alpha").unwrap();
        assert_ne!(alpha_path, store.file_path("profile-beta").unwrap());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&drafts_dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&alpha_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        let mut reopened = Store::with_dir(drafts_dir);
        assert_eq!(
            reopened.get("profile-alpha", &key).unwrap().draft,
            Some(doc_draft("alpha draft", "12", vec!["diagram.png".into()]))
        );
        assert_eq!(
            reopened.get("profile-beta", &key).unwrap().draft,
            Some(doc_draft("beta draft", "3", Vec::new()))
        );
        assert!(reopened.get("profile-gamma", &key).is_none());
    }

    #[test]
    fn newer_edit_clear_retype_second_send_guard_and_restart_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drafts_dir = dir.path().join("drafts");
        let mut store = Store::with_dir(drafts_dir.clone());
        let key = doc_key("doc-9");
        let origin = identity("p1", "inst-1", "life-1");
        let req1 = make_v7(1_800_000_000_000);
        let req2 = make_v7(1_800_000_010_000);

        // Clear + retype never reuses an earlier edit_gen.
        let (gen1, _) = store.set_draft("p1", &key, Some(doc_draft("first", "1", Vec::new())));
        store.set_draft("p1", &key, None);
        let (gen_retyped, _) =
            store.set_draft("p1", &key, Some(doc_draft("retyped", "1", Vec::new())));
        assert!(gen_retyped > gen1);

        // Mark outgoing, reject a conflicting second send at the same key, type a newer draft.
        store
            .mark_outgoing(
                "p1",
                &key,
                doc_outgoing(&req1, &origin, "doc-9", "retyped"),
                Some(gen_retyped),
                None,
            )
            .unwrap();
        assert!(
            store
                .mark_outgoing(
                    "p1",
                    &key,
                    doc_outgoing(&req2, &origin, "doc-9", "other window"),
                    None,
                    None,
                )
                .is_err()
        );
        let (gen2, _) = store.set_draft("p1", &key, Some(doc_draft("newer edit", "1", Vec::new())));
        assert!(gen2 > gen_retyped);

        // Mismatched settle_accepted does not clear outgoing or linked drafts.
        store.settle_accepted("p1", &key, &req2, &[(key.clone(), gen2)]);
        assert!(store.get("p1", &key).unwrap().outgoing.is_some());
        assert!(store.get("p1", &key).unwrap().draft.is_some());

        // Matching settle_accepted clears outgoing but preserves newer edit gen2.
        store.settle_accepted("p1", &key, &req1, &[(key.clone(), gen_retyped)]);
        let after_accept = store.get("p1", &key).unwrap();
        assert!(after_accept.outgoing.is_none());
        assert_eq!(
            after_accept.draft,
            Some(doc_draft("newer edit", "1", Vec::new()))
        );

        // Restart preserves original request_id as uncertain; subsequent refusal keeps it.
        store
            .mark_outgoing(
                "p1",
                &key,
                doc_outgoing(&req2, &origin, "doc-9", "newer edit"),
                Some(gen2),
                None,
            )
            .unwrap();
        flush_store(&mut store, "p1");

        let mut restarted = Store::with_dir(drafts_dir);
        let outgoing = restarted
            .get("p1", &key)
            .unwrap()
            .outgoing
            .expect("outgoing preserved across restart");
        assert_eq!(outgoing.request_id, req2);
        assert!(outgoing.was_uncertain);
        assert_eq!(
            restarted.settle_refused("p1", &key, &req2, None, Some("refused")),
            RefusalSettlement::Cleared
        );
        assert!(restarted.get("p1", &key).unwrap().outgoing.is_some());
    }

    #[test]
    fn seven_day_window_origin_guard_unsent_count_and_no_standalone_option_drafts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut store = Store::with_dir(dir.path().join("drafts"));

        // Standalone option choice without a note is never persisted.
        let d1 = DraftKey::DecisionNote {
            decision_id: "d-1".into(),
        };
        store.set_draft(
            "p1",
            &d1,
            Some(DraftData::DecisionNote {
                note: "   ".into(),
                wording_revision: 2,
                option_id: Some("opt-a".into()),
            }),
        );
        assert!(store.get("p1", &d1).is_none());
        assert_eq!(store.unsent_count("p1"), 0);

        // DecisionNote d-1 + unconfirmed DecisionBatch containing d-1 and option-only d-2 -> 2 (not 3).
        store.set_draft(
            "p1",
            &d1,
            Some(DraftData::DecisionNote {
                note: "note for d1".into(),
                wording_revision: 2,
                option_id: Some("opt-a".into()),
            }),
        );
        let origin = identity("p1", "inst-a", "life-a");
        let sent_ms = 1_750_000_000_000u64;
        let batch_req = make_v7(sent_ms);
        store
            .mark_outgoing(
                "p1",
                &DraftKey::DecisionBatch,
                Outgoing {
                    request_id: batch_req.clone(),
                    origin: Origin::from_identity(&origin),
                    was_uncertain: true,
                    replay_conflicted: false,
                    refused_reason: None,
                    payload: OutgoingPayload::DecisionBatch {
                        answers: vec![
                            PersistedAnswerDraft {
                                decision_id: "d-1".into(),
                                revision: 2,
                                option_id: Some("opt-a".into()),
                                note: Some("note for d1".into()),
                                note_edit_gen: Some(1),
                            },
                            PersistedAnswerDraft {
                                decision_id: "d-2".into(),
                                revision: 1,
                                option_id: Some("opt-b".into()),
                                note: None,
                                note_edit_gen: None,
                            },
                        ],
                    },
                },
                None,
                None,
            )
            .unwrap();
        assert_eq!(store.unsent_count("p1"), 2);

        // UUIDv7 age check and origin mismatch guard.
        let outgoing = store
            .get("p1", &DraftKey::DecisionBatch)
            .unwrap()
            .outgoing
            .unwrap();
        let other_origin = identity("p1", "inst-b", "life-a");
        assert_eq!(
            check_replay(&outgoing, &origin, sent_ms + IDEMPOTENCY_WINDOW_MS - 1),
            ReplayCheck::Allowed
        );
        assert_eq!(
            check_replay(&outgoing, &other_origin, sent_ms + 1_000),
            ReplayCheck::OriginMismatch
        );
        assert!(matches!(
            check_replay(&outgoing, &origin, sent_ms + IDEMPOTENCY_WINDOW_MS),
            ReplayCheck::Expired { sent_at: Some(_) }
        ));
        assert_eq!(image_label(Some(Path::new("nested/shot.png"))), "shot.png");
        assert_eq!(image_label(None), "pasted image");
    }

    #[test]
    fn corrupt_or_unknown_schema_and_concurrent_store_writes_refuse_overwrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drafts_dir = dir.path().join("drafts");
        let key = doc_key("doc-lock");

        // 1. Unknown schema file on disk must never be overwritten.
        let probe = Store::with_dir(drafts_dir.clone());
        let corrupt_path = probe.file_path("p-corrupt").unwrap();
        let future_bytes = br#"{"version":99,"profile_id":"p-corrupt","entries":{}}"#;
        write_profile_file(&corrupt_path, Some(future_bytes)).unwrap();
        let corrupt_store = Mutex::new(Store::with_dir(drafts_dir.clone()));
        corrupt_store.lock().unwrap().set_draft(
            "p-corrupt",
            &key,
            Some(doc_draft("new text", "1", Vec::new())),
        );
        assert!(flush_store_checked(&corrupt_store, "p-corrupt", None).is_err());
        assert_eq!(std::fs::read(&corrupt_path).unwrap(), future_bytes);
        assert!(corrupt_store.lock().unwrap().profiles["p-corrupt"].dirty);

        // 2. Two Store instances (two app copies): A writes; stale B refuses overwrite & send.
        let store_a = Mutex::new(Store::with_dir(drafts_dir.clone()));
        let store_b = Mutex::new(Store::with_dir(drafts_dir));
        let origin = identity("p-two", "inst-1", "life-1");
        let req_b = make_v7(1_800_000_020_000);
        let out_b = doc_outgoing(&req_b, &origin, "doc-lock", "from B");

        // Both load initial empty state.
        assert!(store_a.lock().unwrap().get("p-two", &key).is_none());
        assert!(store_b.lock().unwrap().get("p-two", &key).is_none());

        // A writes its draft to disk.
        store_a.lock().unwrap().set_draft(
            "p-two",
            &key,
            Some(doc_draft("from A", "1", Vec::new())),
        );
        flush_store_checked(&store_a, "p-two", None).expect("A flush succeeds");
        let path_two = store_a.lock().unwrap().file_path("p-two").unwrap();
        let after_a = std::fs::read(&path_two).unwrap();

        // Stale B attempts pre-send persist: rejected without overwriting A's file.
        store_b
            .lock()
            .unwrap()
            .mark_outgoing("p-two", &key, out_b.clone(), None, None)
            .unwrap();
        assert!(
            flush_store_checked(&store_b, "p-two", Some((&key, &req_b, &out_b.payload))).is_err()
        );
        assert_eq!(std::fs::read(&path_two).unwrap(), after_a);
        assert!(store_b.lock().unwrap().profiles["p-two"].dirty);

        // edit_uncertain refuses when outgoing is absent or when a newer draft exists.
        let mut guard_a = store_a.lock().unwrap();
        assert!(
            guard_a
                .edit_uncertain("p-two", &key, &req_b, doc_draft("edit", "1", Vec::new()))
                .is_err()
        );

        // Replacing a refused outgoing requires the exact existing refused slot: once
        // one pane retries and settles it, a second pane's stale retry is rejected.
        let ref_key = doc_key("doc-refused-race");
        let req_orig = make_v7(1_800_000_030_000);
        let req_retry1 = make_v7(1_800_000_040_000);
        let req_retry2 = make_v7(1_800_000_050_000);
        guard_a
            .mark_outgoing(
                "p-two",
                &ref_key,
                doc_outgoing(&req_orig, &origin, "doc-refused-race", "msg A"),
                None,
                None,
            )
            .unwrap();
        guard_a.set_draft("p-two", &ref_key, Some(doc_draft("msg B", "1", Vec::new())));
        assert_eq!(
            guard_a.settle_refused("p-two", &ref_key, &req_orig, None, Some("too long")),
            RefusalSettlement::KeptRefusedOutgoing
        );
        // Wrong refused ID rejected; exact refused ID succeeds; second stale retry after
        // completion is rejected even though outgoing is now None.
        assert!(
            guard_a
                .mark_outgoing(
                    "p-two",
                    &ref_key,
                    doc_outgoing(&req_retry1, &origin, "doc-refused-race", "msg A"),
                    None,
                    Some(&req_b),
                )
                .is_err()
        );
        guard_a
            .mark_outgoing(
                "p-two",
                &ref_key,
                doc_outgoing(&req_retry1, &origin, "doc-refused-race", "msg A"),
                None,
                Some(&req_orig),
            )
            .unwrap();
        guard_a.settle_accepted("p-two", &ref_key, &req_retry1, &[]);
        assert!(
            guard_a
                .mark_outgoing(
                    "p-two",
                    &ref_key,
                    doc_outgoing(&req_retry2, &origin, "doc-refused-race", "msg A"),
                    None,
                    Some(&req_orig),
                )
                .is_err()
        );
        assert!(guard_a.get("p-two", &ref_key).unwrap().outgoing.is_none());
    }
}
