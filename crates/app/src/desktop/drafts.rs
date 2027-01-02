//! Desktop-only opt-in draft recovery and guarded uncertain-send persistence.
//!
//! Only fields that explicitly construct a [`DraftKey`] can reach this store:
//! - the shared discussion composer (Documents, Responses, Sheets, Skills,
//!   Policies, Interactions, the code of a worktree), keyed by stable artifact
//!   identity while keeping original revision metadata, plus per-message waiting
//!   sends stored under `waiting:<discussion storage key>:<request id>` until
//!   promoted to the single outgoing slot, edited, or discarded;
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
//! are never synced or sent to Agent Interface Core. Those about code and those about
//! videos lie in files of their own beside the profile's ([`code_store`], [`store_of`]).

use std::{
    collections::{BTreeMap, HashMap, HashSet},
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

/// Reason recorded on a persisted waiting discussion entry (never posted yet).
pub(in crate::desktop) const WAITING_NOT_SENT_REASON: &str =
    "Nothing was sent before this was closed.";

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
    Artifact {
        kind: Kind,
        id: String,
    },
    ResponseRecord {
        id: u64,
        created_at: String,
    },
    /// The code in a worktree, by a hash of where it is: text is taken before
    /// Agent Interface Core has given its conversation an ID.
    Worktree {
        hash: String,
    },
}

impl DiscussionKey {
    /// The worktree at `path` of the repository with the Git directory `common`.
    pub(in crate::desktop) fn worktree(common: &str, path: &str) -> Self {
        // No path holds the byte between them.
        let hash = digest(&format!("{common}\0{path}"));
        Self::Worktree { hash }
    }

    fn storage_key(&self) -> String {
        match self {
            Self::Artifact { kind, id } => format!("discussion:{}:{id}", kind.name()),
            Self::ResponseRecord { id, created_at } => {
                format!("discussion:response-record:{id}@{created_at}")
            }
            Self::Worktree { hash } => format!("discussion:code:{hash}"),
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
    const WAITING_PREFIX: &'static str = "waiting:";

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

    fn waiting_prefix(&self) -> String {
        format!("{}{}:", Self::WAITING_PREFIX, self.storage_key())
    }

    fn waiting_storage_key(&self, request_id: &str) -> String {
        format!(
            "{}{}:{request_id}",
            Self::WAITING_PREFIX,
            self.storage_key()
        )
    }
}

/// Serializable mirror of [`SheetAnchor`], read back to finish Sheet feedback
/// an earlier version sent whose outcome was never read.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(in crate::desktop) struct PersistedSheetAnchor {
    pub tab_id: String,
    pub row_ids: Vec<String>,
    pub column_ids: Vec<String>,
}

impl PersistedSheetAnchor {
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
/// never decision question text, never image bytes or where a file is on this
/// machine).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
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
        /// About code: the file in the worktree, or the lines of it, that the
        /// text is about. Never what stands there. About a video: the moment.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        place: Option<Box<StoredAnchor>>,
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

impl OutgoingPayload {
    /// Each note this carries, with the `edit_gen` it was sent at.
    fn note_gens(&mut self) -> Vec<(DraftKey, &mut Option<u64>)> {
        match self {
            Self::DecisionBatch { answers } => answers
                .iter_mut()
                .map(|answer| {
                    let decision_id = answer.decision_id.clone();
                    (
                        DraftKey::DecisionNote { decision_id },
                        &mut answer.note_edit_gen,
                    )
                })
                .collect(),
            Self::ConnectionRevise {
                generation,
                message_id,
                note_edit_gen,
                ..
            } => vec![(
                DraftKey::ConnectionRevise {
                    generation: generation.clone(),
                    message_id: message_id.clone(),
                },
                note_edit_gen,
            )],
            _ => Vec::new(),
        }
    }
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
    /// Set when a submission was definitively refused, preserving the refused
    /// message apart from the editable draft without ever marking it uncertain.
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
    /// The refused submission stays in the single outgoing slot with
    /// `refused_reason` until retried, edited or discarded.
    KeptRefusedOutgoing,
}

/// One persisted entry per [`DraftKey`] — separating current editable draft
/// text (with monotonic `edit_gen`) from an in-flight/uncertain submission so
/// a newer edit always survives confirmed completion of an earlier send — or
/// one per-message waiting discussion entry (`waiting:<discussion storage key>:<request id>`)
/// holding its unposted `Outgoing` (with `refused_reason` set and
/// `was_uncertain: false`) and moved `prior_may_have_arrived` flag until
/// promoted to the outgoing slot, edited, or discarded.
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
    /// The entries as the file last held them, so a save can tell this copy's
    /// changes from those another copy of the app has saved since.
    base: BTreeMap<String, Record>,
    /// Strictly monotonic per-profile generation counter so clearing and
    /// retyping a key never reuses an earlier `edit_gen`.
    next_gen: u64,
    /// Counts changes, so a debounced save waits for a pause and quitting
    /// notices a change made after its last save.
    changes: u64,
    timer_scheduled: bool,
    entries: BTreeMap<String, Record>,
    /// Waiting storage keys currently owned by a living pane in this process.
    /// Memory only: never written to the drafts file.
    live_waiting: HashSet<String>,
}

impl ProfileState {
    /// Note a change that still has to be saved.
    fn touch(&mut self) {
        self.dirty = true;
        self.changes = self.changes.saturating_add(1);
    }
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
            match read_profile_file(&path, profile_id) {
                Ok(entries) => {
                    state.next_gen = highest_gen(&entries);
                    state.base.clone_from(&entries);
                    state.entries = entries;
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

    fn collect_unowned_waiting(
        state: &ProfileState,
        key: &DraftKey,
    ) -> Vec<(u64, String, String, Record)> {
        let prefix = key.waiting_prefix();
        let mut entries: Vec<(u64, String, String, Record)> = state
            .entries
            .iter()
            .filter_map(|(k, v)| {
                if state.live_waiting.contains(k) {
                    return None;
                }
                let suffix = k.strip_prefix(&prefix)?;
                let ts = request_id_timestamp_ms(suffix)?;
                let outgoing = v.outgoing.as_ref()?;
                (outgoing.request_id == suffix)
                    .then(|| (ts, k.clone(), suffix.to_owned(), v.clone()))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        entries
    }

    /// List and claim all unowned waiting entries for `key` whose suffix is a
    /// valid UUIDv7 request ID matching `outgoing.request_id`, oldest first,
    /// recording living-pane ownership in `live_waiting` under the same lock.
    fn take_waiting(&mut self, profile_id: &str, key: &DraftKey) -> Vec<(String, Record)> {
        if profile_id.is_empty() {
            return Vec::new();
        }
        let state = self.ensure_loaded(profile_id);
        Self::collect_unowned_waiting(state, key)
            .into_iter()
            .map(|(_, waiting_key, id, record)| {
                state.live_waiting.insert(waiting_key);
                (id, record)
            })
            .collect()
    }

    /// List unowned waiting entries for `key` whose suffix is a valid UUIDv7
    /// request ID matching `outgoing.request_id`, oldest first, without claiming
    /// ownership.
    #[cfg(test)]
    fn unowned_waiting(&mut self, profile_id: &str, key: &DraftKey) -> Vec<(String, Record)> {
        if profile_id.is_empty() {
            return Vec::new();
        }
        let state = self.ensure_loaded(profile_id);
        Self::collect_unowned_waiting(state, key)
            .into_iter()
            .map(|(_, _, id, record)| (id, record))
            .collect()
    }

    /// Atomically move `key`'s current draft (requiring `(expected_gen, expected_present)`)
    /// into a per-message waiting entry (`waiting:<discussion storage key>:<request id>`)
    /// owned by a living pane. Moves `prior_may_have_arrived` with the entry.
    fn keep_waiting(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        expected_gen: u64,
        expected_present: bool,
        mut outgoing: Outgoing,
    ) -> Result<u64, &'static str> {
        if profile_id.is_empty() {
            return Ok(0);
        }
        if request_id_timestamp_ms(&outgoing.request_id).is_none() {
            return Err("Invalid request ID.");
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        let current = state
            .entries
            .get(&storage_key)
            .map_or((0, false), |r| (r.edit_gen, r.draft.is_some()));
        if !Self::state_matches(current, expected_gen, expected_present) {
            return Err("This draft was changed or sent in another pane. Nothing was sent.");
        }
        let mut prior_may_have_arrived = false;
        let mut new_edit_gen = current.0;
        if let Some(record) = state.entries.get_mut(&storage_key) {
            let had = record.draft.take().is_some() || record.prior_may_have_arrived;
            prior_may_have_arrived = std::mem::take(&mut record.prior_may_have_arrived);
            if had {
                state.next_gen = state.next_gen.saturating_add(1);
                record.edit_gen = state.next_gen;
                new_edit_gen = state.next_gen;
            }
            if record.is_empty() {
                state.entries.remove(&storage_key);
            }
        }
        outgoing.was_uncertain = false;
        outgoing.replay_conflicted = false;
        outgoing.refused_reason = Some(WAITING_NOT_SENT_REASON.to_owned());
        let waiting_key = key.waiting_storage_key(&outgoing.request_id);
        state.entries.insert(
            waiting_key.clone(),
            Record {
                edit_gen: 0,
                draft: None,
                outgoing: Some(outgoing),
                prior_may_have_arrived,
            },
        );
        state.live_waiting.insert(waiting_key);
        state.touch();
        Ok(new_edit_gen)
    }

    /// Read-only check on the UI thread before starting uploads/promotion of a
    /// waiting entry: verifies the waiting entry still exists and `key`'s
    /// outgoing slot is free.
    fn check_waiting_promotable(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        waiting_id: &str,
    ) -> Result<(), &'static str> {
        if profile_id.is_empty() {
            return Ok(());
        }
        let state = self.ensure_loaded(profile_id);
        let waiting_key = key.waiting_storage_key(waiting_id);
        let has_waiting = state
            .entries
            .get(&waiting_key)
            .and_then(|r| r.outgoing.as_ref())
            .is_some_and(|o| o.request_id == waiting_id);
        if !has_waiting {
            return Err("This message was already sent or discarded elsewhere. Nothing was sent.");
        }
        if let Some(existing) = state
            .entries
            .get(&key.storage_key())
            .and_then(|r| r.outgoing.as_ref())
        {
            if existing.refused_reason.is_some() {
                return Err(
                    "A previous message was not sent. Retry or discard it before sending a new one.",
                );
            }
            return Err("An earlier submission for this draft is still pending or unconfirmed.");
        }
        Ok(())
    }

    /// Move a waiting entry back into `key`'s editable draft under one lock.
    /// Refused only when a newer draft already exists at `key`; if the waiting
    /// entry is already gone, still restores the text into the draft.
    fn edit_waiting(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        request_id: &str,
        draft: DraftData,
    ) -> Result<(u64, bool), &'static str> {
        if profile_id.is_empty() {
            return Ok((0, false));
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        if state
            .entries
            .get(&storage_key)
            .is_some_and(|r| r.draft.is_some())
        {
            return Err(
                "A newer draft already exists; clear or send it before editing this message.",
            );
        }
        let waiting_key = key.waiting_storage_key(request_id);
        state.live_waiting.remove(&waiting_key);
        let waiting_prior = state
            .entries
            .remove(&waiting_key)
            .is_some_and(|r| r.prior_may_have_arrived);
        state.next_gen = state.next_gen.saturating_add(1);
        let next_gen = state.next_gen;
        let record = state.entries.entry(storage_key.clone()).or_default();
        record.edit_gen = next_gen;
        record.prior_may_have_arrived |= waiting_prior;
        record.draft = draft.is_persistable().then_some(draft);
        let prior = record.prior_may_have_arrived;
        if record.is_empty() {
            state.entries.remove(&storage_key);
        }
        state.touch();
        Ok((next_gen, prior))
    }

    /// Remove a waiting entry from memory (caller flushes to disk).
    fn discard_waiting(&mut self, profile_id: &str, key: &DraftKey, request_id: &str) -> bool {
        if profile_id.is_empty() {
            return false;
        }
        let state = self.ensure_loaded(profile_id);
        let waiting_key = key.waiting_storage_key(request_id);
        let live = state.live_waiting.remove(&waiting_key);
        let removed = state.entries.remove(&waiting_key).is_some();
        if removed {
            state.touch();
        }
        live || removed
    }

    /// Release living-pane ownership of `request_ids` for `key`. Returns `true`
    /// when at least one released entry still exists in `entries`.
    fn release_waiting(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        request_ids: &[String],
    ) -> bool {
        if profile_id.is_empty() || request_ids.is_empty() {
            return false;
        }
        let Some(state) = self.profiles.get_mut(profile_id) else {
            return false;
        };
        let mut released = false;
        for request_id in request_ids {
            let waiting_key = key.waiting_storage_key(request_id);
            if state.live_waiting.remove(&waiting_key) {
                released |= state.entries.contains_key(&waiting_key);
            }
        }
        released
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
        state.touch();
        let needs_timer = !state.timer_scheduled;
        state.timer_scheduled = true;
        (edit_gen, needs_timer)
    }

    /// Whether a store key's current `(edit_gen, has_draft)` matches a caller's
    /// expected state: two absent drafts always match (even after an empty
    /// record was removed from the map), while present drafts must match
    /// `edit_gen` exactly.
    fn state_matches(current: (u64, bool), expected_gen: u64, expected_present: bool) -> bool {
        match (expected_present, current.1) {
            (false, false) => true,
            (true, true) => current.0 == expected_gen,
            _ => false,
        }
    }

    /// Save editable draft text ONLY when `key` currently matches
    /// `(expected_gen, expected_present)`. Prevents a stale view from
    /// overwriting a newer edit or resurrecting a cleared/sent draft.
    fn set_draft_if_state(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        expected_gen: u64,
        expected_present: bool,
        draft: DraftData,
    ) -> Option<(u64, bool)> {
        if profile_id.is_empty() || !draft.is_persistable() {
            return None;
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        let current = state
            .entries
            .get(&storage_key)
            .map_or((0, false), |r| (r.edit_gen, r.draft.is_some()));
        if !Self::state_matches(current, expected_gen, expected_present) {
            return None;
        }
        if state
            .entries
            .get(&storage_key)
            .is_some_and(|r| r.draft.as_ref() == Some(&draft))
        {
            return Some((current.0, false));
        }
        state.next_gen = state.next_gen.saturating_add(1);
        let next_gen = state.next_gen;
        let record = state.entries.entry(storage_key).or_default();
        record.edit_gen = next_gen;
        record.draft = Some(draft);
        state.touch();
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
        state.touch();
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
        state.touch();
        let needs_timer = !state.timer_scheduled;
        state.timer_scheduled = true;
        Ok((next_gen, needs_timer))
    }

    /// Record an outgoing submission before network dispatch. Refuses to
    /// overwrite an existing in-flight, uncertain, or unresolved refused
    /// submission with a different request ID (including from another window).
    /// An uncertain retry requires its own entry to still be there, so one
    /// settled or released elsewhere is never sent again. Allows an exact
    /// retry of the same `request_id`, or — when `replace_refused_id` is
    /// `Some(id)` — atomically replacing ONLY an existing refused outgoing
    /// slot whose `request_id == id` (rejecting missing or already-replaced
    /// slots so two panes cannot double-retry).
    fn mark_outgoing(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        mut outgoing: Outgoing,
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
        } else if outgoing.was_uncertain {
            return Err("That unconfirmed submission was already settled in another window.");
        }
        let record = state.entries.entry(storage_key).or_default();
        outgoing.refused_reason = None;
        record.outgoing = Some(outgoing);
        state.touch();
        Ok(())
    }

    fn mutate_outgoing(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        request_id: &str,
        f: impl FnOnce(&mut Outgoing),
    ) {
        if profile_id.is_empty() {
            return;
        }
        let state = self.ensure_loaded(profile_id);
        if let Some(record) = state.entries.get_mut(&key.storage_key())
            && let Some(outgoing) = &mut record.outgoing
            && outgoing.request_id == request_id
        {
            f(outgoing);
            state.touch();
        }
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
        self.mutate_outgoing(profile_id, key, request_id, |outgoing| {
            outgoing.payload = payload;
        });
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
        state.touch();
    }

    /// Settle an explicit refusal (`Refused` / fresh `Conflict` / upload or
    /// pre-send persist error). If the outgoing request was already uncertain
    /// (`was_uncertain == true`), the refusal cannot prove the earlier attempt
    /// failed and the uncertain record is preserved unchanged. When
    /// `refused_reason` is provided, keeps the refused submission in the
    /// outgoing slot (never marked uncertain), so a draft typed next cannot
    /// replace it. Otherwise restores `restore_draft_if_empty` into an empty
    /// draft slot and returns its new `edit_gen`.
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
        if let Some(reason) = refused_reason {
            if let Some(record) = state.entries.get_mut(&storage_key)
                && let Some(outgoing) = &mut record.outgoing
            {
                outgoing.was_uncertain = false;
                outgoing.refused_reason = Some(reason.to_owned());
                state.touch();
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
            state.touch();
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
        self.mutate_outgoing(profile_id, key, request_id, |outgoing| {
            outgoing.was_uncertain = true;
            outgoing.replay_conflicted = true;
        });
    }

    /// Mark an outgoing submission as uncertain (`Unknown` or `AlreadyPending`).
    fn settle_uncertain(&mut self, profile_id: &str, key: &DraftKey, request_id: &str) {
        self.mutate_outgoing(profile_id, key, request_id, |outgoing| {
            outgoing.was_uncertain = true;
        });
    }

    /// Explicitly clear an outgoing submission (user clicked Discard, Dismiss,
    /// or Change answers). For any key in `mark_prior_keys` that still retains
    /// a draft, records `prior_may_have_arrived = true` so the warning persists
    /// across restart and edits until explicitly cleared or accepted. Whether
    /// it was there to clear.
    fn clear_outgoing(
        &mut self,
        profile_id: &str,
        key: &DraftKey,
        request_id: Option<&str>,
        mark_prior_keys: &[DraftKey],
    ) -> bool {
        if profile_id.is_empty() {
            return false;
        }
        let state = self.ensure_loaded(profile_id);
        let storage_key = key.storage_key();
        let Some(record) = state.entries.get_mut(&storage_key) else {
            return false;
        };
        let matches = request_id
            .is_none_or(|id| record.outgoing.as_ref().is_some_and(|o| o.request_id == id));
        if !matches || record.outgoing.take().is_none() {
            return false;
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
        state.touch();
        true
    }

    /// Prepare a write snapshot for `profile_id` if dirty (or if `force` is
    /// true and a pre-send flush must confirm durability). Refuses to
    /// overwrite a corrupt/unknown-schema file.
    fn take_write_snapshot(
        &mut self,
        profile_id: &str,
        clear_timer: bool,
        force: bool,
    ) -> Result<Option<WriteSnapshot>, std::io::Error> {
        let Some(path) = self.file_path(profile_id) else {
            return Err(std::io::Error::other("no drafts path for profile"));
        };
        let Some(state) = self.profiles.get_mut(profile_id) else {
            return if force {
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
        if !state.dirty && !force {
            return Ok(None);
        }
        state.dirty = false;
        Ok(Some(WriteSnapshot {
            path,
            base: state.base.clone(),
            ours: state.entries.clone(),
            next_gen: state.next_gen,
        }))
    }

    /// Take over what was written: the other copy's changes join this copy's
    /// entries, and edits made while the file was being written stay.
    fn finish_write(
        &mut self,
        profile_id: &str,
        before: &BTreeMap<String, Record>,
        written: Merged,
    ) {
        let Some(state) = self.profiles.get_mut(profile_id) else {
            return;
        };
        let Merged {
            mut entries,
            held,
            next_gen,
        } = written;
        let mut base = entries.clone();
        mark_unconfirmed(&mut base);
        // A submission that could not be written stays here as it is, and
        // keeps its old base so a later save still sees the conflict.
        for key in &held {
            set_outgoing(&mut entries, key, before);
            set_outgoing(&mut base, key, &state.base);
        }
        let joined = merge(
            before,
            &state.entries,
            &entries,
            state.next_gen.max(next_gen),
        );
        for key in &joined.held {
            set_outgoing(&mut base, key, &state.base);
        }
        let mut current = joined.entries;
        for key in &joined.held {
            set_outgoing(&mut current, key, &state.entries);
        }
        state.dirty |= !held.is_empty() || !joined.held.is_empty();
        state.next_gen = joined.next_gen;
        state.entries = current;
        state.base = base;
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
    base: BTreeMap<String, Record>,
    ours: BTreeMap<String, Record>,
    next_gen: u64,
}

/// The outcome of [`merge`].
struct Merged {
    entries: BTreeMap<String, Record>,
    /// Keys where both sides started a different submission. `entries` has
    /// theirs, because it may already be on its way.
    held: Vec<String>,
    next_gen: u64,
}

/// Join this copy's entries (`ours`) with the file's (`theirs`), which another
/// copy of the app may have saved, given what both started from (`base`). Each
/// part of a record only one side changed keeps that change. When both changed
/// the same draft, the text being saved now wins, and a cleared draft never
/// removes the other side's newer text.
fn merge(
    base: &BTreeMap<String, Record>,
    ours: &BTreeMap<String, Record>,
    theirs: &BTreeMap<String, Record>,
    next_gen: u64,
) -> Merged {
    let none = Record::default();
    let mut merged = Merged {
        entries: BTreeMap::new(),
        held: Vec::new(),
        next_gen: next_gen.max(highest_gen(theirs)),
    };
    let mut imported = Vec::new();
    let added = theirs.keys().filter(|key| !ours.contains_key(*key));
    for key in ours.keys().chain(added) {
        let of = |entries: &BTreeMap<String, Record>| entries.get(key).unwrap_or(&none).clone();
        let (base, ours, theirs) = (of(base), of(ours), of(theirs));
        let draft = if ours.draft == base.draft {
            theirs.draft
        } else if theirs.draft == base.draft {
            ours.draft.clone()
        } else {
            ours.draft.clone().or(theirs.draft)
        };
        let edit_gen = if draft == ours.draft {
            ours.edit_gen
        } else {
            // Both copies count on their own, and a pane here may still hold
            // any earlier number: the text gets one never used here.
            merged.next_gen = merged.next_gen.saturating_add(1);
            merged.next_gen
        };
        let ours_outgoing = ours.outgoing.clone();
        let (outgoing, held) = merge_outgoing(base.outgoing, ours.outgoing, theirs.outgoing);
        if held {
            merged.held.push(key.clone());
        }
        if outgoing != ours_outgoing {
            imported.push(key.clone());
        }
        let record = Record {
            edit_gen,
            draft,
            outgoing,
            prior_may_have_arrived: if ours.prior_may_have_arrived == base.prior_may_have_arrived {
                theirs.prior_may_have_arrived
            } else {
                ours.prior_may_have_arrived
            },
        };
        if !record.is_empty() {
            merged.entries.insert(key.clone(), record);
        }
    }
    // A submission taken from the file names its notes by the file's numbers.
    for key in imported {
        let Some(mut outgoing) = merged.entries.get(&key).and_then(|r| r.outgoing.clone()) else {
            continue;
        };
        for (note, number) in outgoing.payload.note_gens() {
            let there = theirs.get(&note.storage_key());
            let here = merged.entries.get(&note.storage_key());
            *number = match (there, here) {
                (Some(there), Some(here))
                    if there.draft == here.draft && *number == Some(there.edit_gen) =>
                {
                    Some(here.edit_gen)
                }
                _ => None,
            };
        }
        if let Some(record) = merged.entries.get_mut(&key) {
            record.outgoing = Some(outgoing);
        }
    }
    merged
}

/// The submission to keep, and whether both sides started a different one. A
/// submission either side settled or replaced is never brought back.
fn merge_outgoing(
    base: Option<Outgoing>,
    ours: Option<Outgoing>,
    theirs: Option<Outgoing>,
) -> (Option<Outgoing>, bool) {
    fn id(outgoing: &Option<Outgoing>) -> Option<&str> {
        outgoing.as_ref().map(|o| o.request_id.as_str())
    }
    // Each copy numbers the notes on its own, so the numbers say no change.
    fn same(a: &Option<Outgoing>, b: &Option<Outgoing>) -> bool {
        let plain = |outgoing: &Option<Outgoing>| {
            let mut outgoing = outgoing.clone();
            if let Some(outgoing) = &mut outgoing {
                for (_, number) in outgoing.payload.note_gens() {
                    *number = None;
                }
            }
            outgoing
        };
        plain(a) == plain(b)
    }
    if same(&ours, &theirs) {
        (ours, false)
    } else if same(&ours, &base) {
        (theirs, false)
    } else if same(&theirs, &base) || id(&ours) == id(&theirs) {
        (ours, false)
    } else if id(&ours) == id(&base) {
        (theirs, false)
    } else if id(&theirs) == id(&base) {
        (ours, false)
    } else {
        let held = ours.is_some();
        (theirs, held)
    }
}

/// Give `key` the submission it has in `from`.
fn set_outgoing(
    entries: &mut BTreeMap<String, Record>,
    key: &str,
    from: &BTreeMap<String, Record>,
) {
    let outgoing = from.get(key).and_then(|record| record.outgoing.clone());
    let record = entries.entry(key.to_owned()).or_default();
    record.outgoing = outgoing;
    if record.is_empty() {
        entries.remove(key);
    }
}

fn highest_gen(entries: &BTreeMap<String, Record>) -> u64 {
    entries.values().map(|r| r.edit_gen).max().unwrap_or(0)
}

/// Any submission found on disk that was not definitively refused had no
/// confirmed outcome there and must be treated as "may have been sent".
fn mark_unconfirmed(entries: &mut BTreeMap<String, Record>) {
    for outgoing in entries.values_mut().filter_map(|r| r.outgoing.as_mut()) {
        outgoing.was_uncertain |= outgoing.refused_reason.is_none();
    }
}

/// Acquire a brief advisory exclusive lock on `directory` using the OS file
/// lock (automatically released by the kernel on crash, with no marker path).
fn lock_directory(directory: &Path) -> std::io::Result<std::fs::File> {
    let file = ensure_private_dir(directory)?;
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

/// Read a profile's drafts file; a missing file has no entries. Opens only a
/// regular file, so a link or pipe in its place neither redirects nor blocks.
fn read_profile_file(path: &Path, profile_id: &str) -> std::io::Result<BTreeMap<String, Record>> {
    use std::{io::Read as _, os::unix::fs::OpenOptionsExt as _};
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("drafts file is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let mut file: ProfileFile = serde_json::from_slice(&bytes)?;
    if file.version != SCHEMA_VERSION || file.profile_id != profile_id {
        return Err(std::io::Error::other("unsupported drafts file schema"));
    }
    mark_unconfirmed(&mut file.entries);
    file.entries.retain(|_, record| !record.is_empty());
    Ok(file.entries)
}

/// Deterministic, path-safe per-profile filename (`<sha256-hex>.json`).
fn profile_filename(profile_id: &str) -> String {
    digest(profile_id) + ".json"
}

/// The SHA-256 of `text` in hexadecimal digits.
fn digest(text: &str) -> String {
    let mut digits = String::with_capacity(64);
    for byte in Sha256::digest(text.as_bytes()) {
        let _ = write!(&mut digits, "{byte:02x}");
    }
    digits
}

/// Write `payload` atomically to `path` with mode `0600` inside a `0700`
/// directory using `tempfile::NamedTempFile`, or remove `path` when `None`.
pub(in crate::desktop) fn write_profile_file(
    path: &Path,
    payload: Option<&[u8]>,
) -> std::io::Result<()> {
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
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// Create `directory` if needed and make it private, through one handle that
/// is never opened through a link.
pub(in crate::desktop) fn ensure_private_dir(directory: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(directory)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o700))?;
    Ok(file)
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
    if merge_profile_under_write_lock(store, profile_id, clear_timer, force, verify_outgoing)? {
        return Ok(());
    }
    Err(std::io::Error::other(
        "another copy of the app has an unfinished message for the same item",
    ))
}

/// Join `profile_id`'s file and what is held here, in both. Whether all of it
/// could be written: a submission is not where another copy has its own.
fn merge_profile_under_write_lock(
    store: &Mutex<Store>,
    profile_id: &str,
    clear_timer: bool,
    force: bool,
    verify_outgoing: Option<(&DraftKey, &str, &OutgoingPayload)>,
) -> std::io::Result<bool> {
    let snapshot = store
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take_write_snapshot(profile_id, clear_timer, force)?;
    let Some(WriteSnapshot {
        path,
        base,
        ours,
        next_gen,
    }) = snapshot
    else {
        return Ok(true);
    };
    let result = (|| -> std::io::Result<Merged> {
        let directory = path
            .parent()
            .ok_or_else(|| std::io::Error::other("no drafts directory"))?;
        let _dir_lock = lock_directory(directory)?;
        let theirs = read_profile_file(&path, profile_id)?;
        let merged = merge(&base, &ours, &theirs, next_gen);
        if let Some((key, expected_id, expected_payload)) = verify_outgoing {
            let valid = merged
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
        let payload = if merged.entries.is_empty() {
            None
        } else {
            Some(serde_json::to_vec(&ProfileFile {
                version: SCHEMA_VERSION,
                profile_id: profile_id.to_owned(),
                entries: merged.entries.clone(),
            })?)
        };
        write_profile_file(&path, payload.as_deref())?;
        Ok(merged)
    })();
    let mut guard = store.lock().unwrap_or_else(|poison| poison.into_inner());
    match result {
        Ok(merged) => {
            let whole = merged.held.is_empty();
            guard.finish_write(profile_id, &ours, merged);
            Ok(whole)
        }
        Err(error) => {
            tracing::warn!(event = "drafts_save_failed", %error, "Could not save local drafts");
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

/// Take over what another copy of the app has written of `profile_id` since,
/// before something it may have settled is changed here. After an error that is
/// not known. Waits for the disk and for the other copy: never call it on the UI
/// thread, which then announces the change.
pub(in crate::desktop) fn take_other_copies(profile_id: &str) -> std::io::Result<()> {
    let _write = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    // Kept in no file, it is known to this copy alone.
    let kept = lock_store().file_path(profile_id).is_some();
    if kept {
        merge_profile_under_write_lock(&STORE, profile_id, false, true, None)?;
    }
    Ok(())
}

/// Atomically promote a waiting discussion entry (`waiting_id`) into `key`'s
/// outgoing slot with its final `outgoing` payload under `WRITE_LOCK` and the
/// directory lock, directly before HTTP dispatch. Reads and merges with disk
/// first; checks in the merged state that the waiting entry is still present
/// and the outgoing slot is free. On `Err`, nothing is written, the waiting
/// entry stays untouched, and the profile is marked dirty again so an
/// unwritten waiting entry is never skipped on close. Once written, returns
/// `Ok` for this message even if another key was held during merge.
fn promote_waiting_with(
    store: &Mutex<Store>,
    profile_id: &str,
    key: &DraftKey,
    waiting_id: &str,
    mut outgoing: Outgoing,
) -> Result<(), &'static str> {
    if profile_id.is_empty() {
        return Ok(());
    }
    let _write = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let snapshot = store
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take_write_snapshot(profile_id, false, true)
        .map_err(|error| {
            tracing::warn!(
                event = "drafts_promote_failed",
                %error,
                "Could not prepare local drafts for waiting promotion"
            );
            not_saved(false)
        })?;
    let Some(WriteSnapshot {
        path,
        base,
        ours,
        next_gen,
    }) = snapshot
    else {
        return Err(not_saved(false));
    };
    let waiting_key = key.waiting_storage_key(waiting_id);
    let storage_key = key.storage_key();
    let result: Result<Merged, &'static str> = (|| {
        let directory = path.parent().ok_or_else(|| not_saved(false))?;
        let _dir_lock = lock_directory(directory).map_err(|error| {
            tracing::warn!(
                event = "drafts_promote_failed",
                %error,
                "Could not lock local drafts directory"
            );
            not_saved(false)
        })?;
        let theirs = read_profile_file(&path, profile_id).map_err(|error| {
            tracing::warn!(
                event = "drafts_promote_failed",
                %error,
                "Could not read local drafts"
            );
            not_saved(false)
        })?;
        let mut merged = merge(&base, &ours, &theirs, next_gen);
        let has_waiting = merged
            .entries
            .get(&waiting_key)
            .and_then(|r| r.outgoing.as_ref())
            .is_some_and(|o| o.request_id == waiting_id);
        if !has_waiting {
            return Err("This message was already sent or discarded elsewhere. Nothing was sent.");
        }
        if merged.held.contains(&storage_key) {
            return Err("An earlier submission for this draft is still pending or unconfirmed.");
        }
        if let Some(existing) = merged
            .entries
            .get(&storage_key)
            .and_then(|r| r.outgoing.as_ref())
        {
            if existing.refused_reason.is_some() {
                return Err(
                    "A previous message was not sent. Retry or discard it before sending a new one.",
                );
            }
            return Err("An earlier submission for this draft is still pending or unconfirmed.");
        }
        let waiting_prior = merged
            .entries
            .remove(&waiting_key)
            .is_some_and(|r| r.prior_may_have_arrived);
        let record = merged.entries.entry(storage_key.clone()).or_default();
        outgoing.was_uncertain = false;
        outgoing.replay_conflicted = false;
        outgoing.refused_reason = None;
        record.outgoing = Some(outgoing);
        record.prior_may_have_arrived |= waiting_prior;
        let payload = if merged.entries.is_empty() {
            None
        } else {
            Some(
                serde_json::to_vec(&ProfileFile {
                    version: SCHEMA_VERSION,
                    profile_id: profile_id.to_owned(),
                    entries: merged.entries.clone(),
                })
                .map_err(|_| not_saved(false))?,
            )
        };
        write_profile_file(&path, payload.as_deref()).map_err(|error| {
            tracing::warn!(
                event = "drafts_promote_failed",
                %error,
                "Could not write local drafts"
            );
            not_saved(false)
        })?;
        Ok(merged)
    })();
    let mut guard = store.lock().unwrap_or_else(|poison| poison.into_inner());
    match result {
        Ok(merged) => {
            guard.finish_write(profile_id, &ours, merged);
            if let Some(state) = guard.profiles.get_mut(profile_id) {
                state.live_waiting.remove(&waiting_key);
            }
            Ok(())
        }
        Err(why) => {
            guard.mark_dirty(profile_id);
            Err(why)
        }
    }
}

/// Count of unsent drafts and uncertain/in-flight sends for `profile_id`, those
/// about code and videos too, or `None` when some of its saved drafts could not be read and
/// the number isn't known.
pub(in crate::desktop) fn unsent_count(profile_id: &str) -> Option<usize> {
    let mut store = lock_store();
    let video = store_of(profile_id, Kind::Video);
    [profile_id, code_store(profile_id).as_str(), video.as_str()]
        .into_iter()
        .map(|name| {
            let count = store.unsent_count(name);
            let unreadable = store
                .profiles
                .get(name)
                .is_some_and(|state| state.corrupt_on_disk);
            (!unreadable).then_some(count)
        })
        .sum()
}

/// What stands for `profile_id` where its drafts about code are kept, so that they
/// lie in a file of their own: an app from before them could read none of the
/// profile's drafts with one of these among them. An ID holds no space, so this is
/// no profile's; without an ID there is none here either, and nothing is kept.
pub(in crate::desktop) fn code_store(profile_id: &str) -> String {
    beside(profile_id, "code")
}

/// What stands for `profile_id` where its drafts about a `kind` with an ID are kept. Those
/// about videos have a file of their own, for the same reason as those about code.
pub(in crate::desktop) fn store_of(profile_id: &str, kind: Kind) -> String {
    match kind {
        Kind::Video => beside(profile_id, "video"),
        _ => profile_id.to_owned(),
    }
}

fn beside(profile_id: &str, what: &str) -> String {
    if profile_id.is_empty() {
        return String::new();
    }
    format!("{profile_id} {what}")
}

/// Bumped on the UI thread whenever local draft state changes, so views bound
/// to the same key can check their key and sync cheaply.
#[derive(Default)]
pub(in crate::desktop) struct Changed;

impl gpui::Global for Changed {}

/// Announce on the UI thread that local draft state changed. Never call from a
/// worker thread.
pub(in crate::desktop) fn notify_changed(cx: &mut gpui::App) {
    cx.default_global::<Changed>();
}

/// Lightweight `(edit_gen, has_draft)` summary for `(profile_id, key)`,
/// without cloning the full [`Record`].
pub(in crate::desktop) fn draft_state(profile_id: &str, key: &DraftKey) -> (u64, bool) {
    if profile_id.is_empty() {
        return (0, false);
    }
    let mut store = lock_store();
    store
        .ensure_loaded(profile_id)
        .entries
        .get(&key.storage_key())
        .map_or((0, false), |record| {
            (record.edit_gen, record.draft.is_some())
        })
}

/// Whether the store's current `(edit_gen, has_draft)` matches a caller's
/// expected state (two absent drafts always match; present drafts compare
/// `edit_gen`).
pub(in crate::desktop) fn draft_state_matches(
    profile_id: &str,
    key: &DraftKey,
    expected_gen: u64,
    expected_present: bool,
) -> bool {
    Store::state_matches(draft_state(profile_id, key), expected_gen, expected_present)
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

/// List and claim all unowned waiting entries for discussion `key`, oldest
/// first, so each waiting row stands in one living pane at a time.
pub(in crate::desktop) fn take_waiting(profile_id: &str, key: &DraftKey) -> Vec<(String, Record)> {
    lock_store().take_waiting(profile_id, key)
}

/// Read all unowned waiting entries for discussion `key`, oldest first,
/// without claiming ownership.
#[cfg(test)]
pub(in crate::desktop) fn unowned_waiting(
    profile_id: &str,
    key: &DraftKey,
) -> Vec<(String, Record)> {
    lock_store().unowned_waiting(profile_id, key)
}

/// Atomically move `key`'s current draft into a per-message waiting entry
/// owned by the calling pane, and notify observers.
pub(in crate::desktop) fn keep_waiting(
    profile_id: &str,
    key: &DraftKey,
    expected_gen: u64,
    expected_present: bool,
    outgoing: Outgoing,
    cx: &mut gpui::App,
) -> Result<u64, &'static str> {
    let edit_gen =
        lock_store().keep_waiting(profile_id, key, expected_gen, expected_present, outgoing)?;
    notify_changed(cx);
    Ok(edit_gen)
}

/// Read-only check on the UI thread that `waiting_id` still exists and `key`'s
/// outgoing slot is free before starting uploads or promotion.
pub(in crate::desktop) fn check_waiting_promotable(
    profile_id: &str,
    key: &DraftKey,
    waiting_id: &str,
) -> Result<(), &'static str> {
    lock_store().check_waiting_promotable(profile_id, key, waiting_id)
}

/// Move a waiting entry back into `key`'s editable draft under one lock and
/// flush immediately in the background. Returns `(edit_gen, prior_may_have_arrived)`.
pub(in crate::desktop) fn edit_waiting(
    profile_id: &str,
    key: &DraftKey,
    request_id: &str,
    draft: DraftData,
    cx: &mut gpui::App,
) -> Result<(u64, bool), &'static str> {
    let result = lock_store().edit_waiting(profile_id, key, request_id, draft)?;
    notify_changed(cx);
    flush_profile_in_background(profile_id, cx);
    Ok(result)
}

/// Discard a waiting entry and flush immediately in the background.
pub(in crate::desktop) fn discard_waiting(
    profile_id: &str,
    key: &DraftKey,
    request_id: &str,
    cx: &mut gpui::App,
) {
    if !lock_store().discard_waiting(profile_id, key, request_id) {
        return;
    }
    notify_changed(cx);
    flush_profile_in_background(profile_id, cx);
}

/// Release living-pane ownership of `request_ids` for `key` and notify
/// observers when any released waiting entry remains in the store.
pub(in crate::desktop) fn release_waiting(
    profile_id: &str,
    key: &DraftKey,
    request_ids: &[String],
    cx: &mut gpui::App,
) {
    if lock_store().release_waiting(profile_id, key, request_ids) {
        notify_changed(cx);
    }
}

/// Schedule an immediate background flush of one profile's drafts file.
pub(in crate::desktop) fn flush_profile_in_background(profile_id: &str, cx: &gpui::App) {
    if profile_id.is_empty() {
        return;
    }
    let profile_id = profile_id.to_owned();
    cx.background_executor()
        .spawn(async move {
            let _ = flush_profile_with(&STORE, &profile_id, false, false, None);
        })
        .detach();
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
    notify_changed(cx);
    if needs_timer {
        schedule_debounced_flush(profile_id.to_owned(), cx);
    }
    edit_gen
}

/// Save editable draft text ONLY when `key` currently matches
/// `(expected_gen, expected_present)`. Returns the new `edit_gen` if written,
/// or `None` when the caller is stale.
pub(in crate::desktop) fn save_draft_if_state(
    profile_id: &str,
    key: &DraftKey,
    expected_gen: u64,
    expected_present: bool,
    draft: DraftData,
    cx: &mut gpui::App,
) -> Option<u64> {
    let (edit_gen, needs_timer) =
        lock_store().set_draft_if_state(profile_id, key, expected_gen, expected_present, draft)?;
    notify_changed(cx);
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
    notify_changed(cx);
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
    notify_changed(cx);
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
                    .map_or(0, |state| state.changes);
                timer.timer(SAVE_AFTER).await;
                let still_typing = lock_store()
                    .profiles
                    .get(&profile_id)
                    .is_some_and(|state| state.changes != before);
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
) -> Result<(), &'static str> {
    lock_store().mark_outgoing(profile_id, key, outgoing, None)
}

/// Mark a retry of a persisted refused submission (matching
/// `replace_refused_id`) with a fresh request ID while preserving any newer
/// editable draft at `key`.
pub(in crate::desktop) fn mark_outgoing_replacing_refused(
    profile_id: &str,
    key: &DraftKey,
    outgoing: Outgoing,
    replace_refused_id: Option<&str>,
) -> Result<(), &'static str> {
    lock_store().mark_outgoing(profile_id, key, outgoing, replace_refused_id)
}

/// Atomically promote waiting entry `waiting_id` into `key`'s outgoing slot
/// with its final `outgoing` payload on disk before HTTP dispatch.
pub(in crate::desktop) fn promote_waiting(
    profile_id: &str,
    key: &DraftKey,
    waiting_id: &str,
    outgoing: Outgoing,
) -> Result<(), &'static str> {
    promote_waiting_with(&STORE, profile_id, key, waiting_id, outgoing)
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
/// on the worker. Never clears an already-uncertain entry. With a
/// `refused_reason`, the refused submission stays in the outgoing slot.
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
) -> bool {
    let cleared = lock_store().clear_outgoing(profile_id, key, request_id, mark_prior_keys);
    notify_changed(cx);
    let profile_id = profile_id.to_owned();
    cx.background_executor()
        .spawn(async move {
            let _ = flush_profile_with(&STORE, &profile_id, false, false, None);
        })
        .detach();
    cleared
}

/// Explicitly clear an outgoing submission without marking any draft warning.
/// Whether it was there to clear.
pub(in crate::desktop) fn clear_outgoing(
    profile_id: &str,
    key: &DraftKey,
    request_id: Option<&str>,
    cx: &mut gpui::App,
) -> bool {
    clear_outgoing_keeping_warning(profile_id, key, request_id, &[], cx)
}

/// Clear a submission that was refused, and still is: the same request can have
/// been sent again since. Whether it was there to clear.
pub(in crate::desktop) fn clear_refused(
    profile_id: &str,
    key: &DraftKey,
    request_id: &str,
    cx: &mut gpui::App,
) -> bool {
    let cleared = {
        let mut store = lock_store();
        let outgoing = store.get(profile_id, key).and_then(|r| r.outgoing);
        outgoing.is_some_and(|o| o.refused_reason.is_some())
            && store.clear_outgoing(profile_id, key, Some(request_id), &[])
    };
    notify_changed(cx);
    flush_profile_in_background(profile_id, cx);
    cleared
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

/// Counts changes to any profile's drafts, so quitting notices one made after
/// its last save.
pub(in crate::desktop) fn edit_generation() -> u64 {
    let store = lock_store();
    store.profiles.values().map(|state| state.changes).sum()
}

/// Synchronously flush every dirty profile on app quit and wait for any
/// in-flight background write holding `WRITE_LOCK` to finish. Returns the
/// error when a profile's drafts could not be saved.
pub(in crate::desktop) fn flush_all() -> std::io::Result<()> {
    let _write = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let dirty = lock_store().dirty_profiles();
    let mut result = Ok(());
    for profile_id in dirty {
        let saved = flush_profile_under_write_lock(&STORE, &profile_id, false, false, None);
        result = result.and(saved);
    }
    result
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

#[cfg(all(test, not(feature = "skip-shell-tests")))]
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
            place: None,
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
        let shared = Mutex::new(std::mem::replace(store, Store::new()));
        flush_store_checked(&shared, profile_id, None).expect("write profile drafts");
        *store = shared.into_inner().unwrap();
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

        // Keep waiting, promote into outgoing, reject a conflicting second send, type a newer draft.
        store
            .keep_waiting(
                "p1",
                &key,
                gen_retyped,
                true,
                doc_outgoing(&req1, &origin, "doc-9", "retyped"),
            )
            .unwrap();
        let shared = Mutex::new(std::mem::replace(&mut store, Store::new()));
        promote_waiting_with(
            &shared,
            "p1",
            &key,
            &req1,
            doc_outgoing(&req1, &origin, "doc-9", "retyped"),
        )
        .unwrap();
        store = shared.into_inner().unwrap();
        assert!(
            store
                .mark_outgoing(
                    "p1",
                    &key,
                    doc_outgoing(&req2, &origin, "doc-9", "other window"),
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
            .keep_waiting(
                "p1",
                &key,
                gen2,
                true,
                doc_outgoing(&req2, &origin, "doc-9", "newer edit"),
            )
            .unwrap();
        let shared = Mutex::new(std::mem::replace(&mut store, Store::new()));
        promote_waiting_with(
            &shared,
            "p1",
            &key,
            &req2,
            doc_outgoing(&req2, &origin, "doc-9", "newer edit"),
        )
        .unwrap();
        store = shared.into_inner().unwrap();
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
                    was_uncertain: false,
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
    fn unknown_schema_is_never_overwritten_and_two_copies_keep_each_others_work() {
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

        // 2. Two Store instances (two app copies): B's send keeps the draft A saved.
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

        store_b
            .lock()
            .unwrap()
            .mark_outgoing("p-two", &key, out_b.clone(), None)
            .unwrap();
        flush_store_checked(&store_b, "p-two", Some((&key, &req_b, &out_b.payload)))
            .expect("B's send is recorded");
        let both = store_b.lock().unwrap().get("p-two", &key).unwrap();
        assert_eq!(both.draft, Some(doc_draft("from A", "1", Vec::new())));
        assert_eq!(both.outgoing, Some(out_b));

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
                    Some(&req_b),
                )
                .is_err()
        );
        guard_a
            .mark_outgoing(
                "p-two",
                &ref_key,
                doc_outgoing(&req_retry1, &origin, "doc-refused-race", "msg A"),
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
                    Some(&req_orig),
                )
                .is_err()
        );
        assert!(guard_a.get("p-two", &ref_key).unwrap().outgoing.is_none());
    }

    /// Two copies of the app on one drafts folder, both past their first load.
    fn two_copies(dir: &Path) -> [Mutex<Store>; 2] {
        let copy = || {
            let mut store = Store::with_dir(dir.join("drafts"));
            store.ensure_loaded("p1");
            Mutex::new(store)
        };
        [copy(), copy()]
    }

    fn draft_of(store: &Mutex<Store>, key: &DraftKey) -> Option<DraftData> {
        store.lock().unwrap().get("p1", key).and_then(|r| r.draft)
    }

    #[test]
    fn two_copies_of_the_app_keep_each_others_drafts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let [a, b] = two_copies(dir.path());
        let (one, two) = (doc_key("one"), doc_key("two"));
        let text = |text: &str| Some(doc_draft(text, "1", Vec::new()));
        let set = |store: &Mutex<Store>, key: &DraftKey, draft| {
            store.lock().unwrap().set_draft("p1", key, draft).0
        };
        let save = |store: &Mutex<Store>| flush_store_checked(store, "p1", None).expect("saved");

        set(&a, &one, text("from A"));
        save(&a);
        set(&b, &two, text("from B"));
        save(&b);
        let reopened = Mutex::new(Store::with_dir(dir.path().join("drafts")));
        assert_eq!(draft_of(&reopened, &one), text("from A"));
        assert_eq!(draft_of(&reopened, &two), text("from B"));

        // A draft one copy removes stays removed when the other saves.
        set(&b, &one, None);
        save(&b);
        set(&a, &two, text("A goes on"));
        save(&a);
        assert_eq!(draft_of(&a, &one), None);

        // Both copies edit one draft: the later save wins, and the number the
        // first copy's field holds no longer names the stored text.
        let held = set(&b, &two, text("B again"));
        set(&a, &two, text("A again"));
        save(&b);
        save(&a);
        assert_eq!(draft_of(&a, &two), text("A again"));
        set(&b, &one, text("unrelated"));
        save(&b);
        assert_eq!(draft_of(&b, &two), text("A again"));
        assert!(
            b.lock()
                .unwrap()
                .clear_draft_if_gen("p1", &two, held)
                .is_none()
        );
    }

    #[test]
    fn a_draft_from_another_copy_never_takes_a_number_used_here() {
        let dir = tempfile::tempdir().expect("tempdir");
        let [a, b] = two_copies(dir.path());
        let one = doc_key("one");
        let text = |text: &str| Some(doc_draft(text, "1", Vec::new()));
        let set = |store: &Mutex<Store>, key: &DraftKey, draft| {
            store.lock().unwrap().set_draft("p1", key, draft).0
        };
        let save = |store: &Mutex<Store>| flush_store_checked(store, "p1", None).expect("saved");

        // A's first pane still holds the number of the text before the last.
        let first_pane = set(&a, &one, text("first"));
        set(&a, &one, text("second"));
        save(&a);
        assert_eq!(set(&b, &one, text("from B")), first_pane);
        save(&b);
        set(&a, &doc_key("other"), text("unrelated"));
        save(&a);
        assert_eq!(draft_of(&a, &one), text("from B"));
        let cleared = a.lock().unwrap().clear_draft_if_gen("p1", &one, first_pane);
        assert!(cleared.is_none());
    }

    #[test]
    fn a_batch_from_another_copy_still_names_its_note() {
        let dir = tempfile::tempdir().expect("tempdir");
        let [a, b] = two_copies(dir.path());
        let note = DraftKey::DecisionNote {
            decision_id: "d1".into(),
        };
        let set = |store: &Mutex<Store>, key: &DraftKey, draft| {
            store.lock().unwrap().set_draft("p1", key, draft).0
        };
        // B counted further, so the note gets another number there.
        for n in 0..3 {
            set(
                &b,
                &doc_key("b"),
                Some(doc_draft(&n.to_string(), "1", Vec::new())),
            );
        }
        let written = DraftData::DecisionNote {
            note: "because".into(),
            wording_revision: 1,
            option_id: None,
        };
        let sent_at = set(&a, &note, Some(written));
        let request = make_v7(1_800_000_000_000);
        let batch = Outgoing {
            payload: OutgoingPayload::DecisionBatch {
                answers: vec![PersistedAnswerDraft {
                    decision_id: "d1".into(),
                    revision: 1,
                    option_id: None,
                    note: Some("because".into()),
                    note_edit_gen: Some(sent_at),
                }],
            },
            ..doc_outgoing(&request, &identity("p1", "inst-1", "life-1"), "doc", "")
        };
        a.lock()
            .unwrap()
            .mark_outgoing("p1", &DraftKey::DecisionBatch, batch.clone(), None)
            .unwrap();
        let verify = Some((&DraftKey::DecisionBatch, request.as_str(), &batch.payload));
        flush_store_checked(&a, "p1", verify).expect("A sends");
        let names_its_note = |store: &Mutex<Store>| {
            let mut store = store.lock().unwrap();
            let number = store.get("p1", &note).unwrap().edit_gen;
            let sent = store.get("p1", &DraftKey::DecisionBatch).unwrap().outgoing;
            let Some(OutgoingPayload::DecisionBatch { answers }) = sent.map(|o| o.payload) else {
                panic!("no batch");
            };
            assert_eq!(answers[0].note_edit_gen, Some(number));
            number
        };
        flush_store_checked(&b, "p1", None).unwrap();
        assert_ne!(names_its_note(&b), sent_at);

        // The file now has B's numbers. A keeps its own, and can send again.
        set(
            &a,
            &doc_key("a"),
            Some(doc_draft("unrelated", "1", Vec::new())),
        );
        flush_store_checked(&a, "p1", verify).expect("A sends again");
        assert_eq!(names_its_note(&a), sent_at);
    }

    #[test]
    fn another_copys_submission_is_neither_replaced_nor_brought_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let [a, b] = two_copies(dir.path());
        let (key, note) = (doc_key("doc"), doc_key("note"));
        let origin = identity("p1", "inst-1", "life-1");
        let (req_a, req_b) = (make_v7(1_800_000_000_000), make_v7(1_800_000_010_000));
        let out_a = doc_outgoing(&req_a, &origin, "doc", "from A");
        let out_b = doc_outgoing(&req_b, &origin, "doc", "from B");
        let send = |store: &Mutex<Store>, out: &Outgoing| {
            store
                .lock()
                .unwrap()
                .mark_outgoing("p1", &key, out.clone(), None)
                .unwrap();
            let verify = Some((&key, out.request_id.as_str(), &out.payload));
            flush_store_checked(store, "p1", verify)
        };
        let outgoing = |store: &Mutex<Store>| {
            let record = store.lock().unwrap().get("p1", &key);
            record.and_then(|r| r.outgoing).map(|o| o.request_id)
        };

        // B does not send over A's submission, but its other drafts are saved.
        send(&a, &out_a).expect("A sends");
        assert!(send(&b, &out_b).is_err());
        let text = Some(doc_draft("kept", "1", Vec::new()));
        b.lock().unwrap().set_draft("p1", &note, text.clone());
        // Saved, but B's own message still isn't, which quitting must say.
        assert!(flush_store_checked(&b, "p1", None).is_err());
        let reopened = Mutex::new(Store::with_dir(dir.path().join("drafts")));
        assert_eq!(draft_of(&reopened, &note), text);
        assert_eq!(outgoing(&reopened), Some(req_a.clone()));
        assert_eq!(outgoing(&b), Some(req_b.clone()));

        // B's refused text comes back as its draft, and A's submission shows.
        let back = doc_draft("from B", "1", Vec::new());
        let settled =
            b.lock()
                .unwrap()
                .settle_refused("p1", &key, &req_b, Some(back.clone()), None);
        assert!(matches!(settled, RefusalSettlement::RestoredDraft(_)));
        flush_store_checked(&b, "p1", None).unwrap();
        assert_eq!(draft_of(&b, &key), Some(back));
        assert_eq!(outgoing(&b), Some(req_a.clone()));

        // Once A settles it, B's old view of it cannot be sent again.
        a.lock().unwrap().settle_accepted("p1", &key, &req_a, &[]);
        flush_store_checked(&a, "p1", None).unwrap();
        assert!(send(&b, &out_a).is_err());
        flush_store_checked(&b, "p1", None).unwrap();
        assert_eq!(outgoing(&b), None);
    }

    #[test]
    fn a_link_or_pipe_in_place_of_the_file_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::with_dir(dir.path().join("drafts"));
        let path = store.file_path("p1").unwrap();
        ensure_private_dir(path.parent().unwrap()).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::write(&elsewhere, "{}").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
        assert!(read_profile_file(&path, "p1").is_err());
        std::fs::remove_file(&path).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        assert!(read_profile_file(&path, "p1").is_err());
    }

    #[test]
    fn waiting_entries_keep_order_prior_flag_and_edit_or_discard() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drafts_dir = dir.path().join("drafts");
        let mut store = Store::with_dir(drafts_dir.clone());
        let key = doc_key("doc-wait");
        let origin = identity("p1", "inst-1", "life-1");
        let older = make_v7(1_800_000_001_000);
        let newer = make_v7(1_800_000_002_000);

        // Start from an edited uncertain send so prior_may_have_arrived is set.
        let orig = make_v7(1_800_000_000_000);
        store
            .mark_outgoing(
                "p1",
                &key,
                doc_outgoing(&orig, &origin, "doc-wait", "orig"),
                None,
            )
            .unwrap();
        let (gen1, _) = store
            .edit_uncertain("p1", &key, &orig, doc_draft("first", "1", Vec::new()))
            .unwrap();
        assert!(store.get("p1", &key).unwrap().prior_may_have_arrived);

        // Mismatched (gen, present) fails and changes nothing.
        assert!(
            store
                .keep_waiting(
                    "p1",
                    &key,
                    gen1 + 1,
                    true,
                    doc_outgoing(&older, &origin, "doc-wait", "first"),
                )
                .is_err()
        );
        assert!(store.get("p1", &key).unwrap().draft.is_some());

        // Matching keep_waiting moves draft + prior_may_have_arrived into a live waiting entry.
        store
            .keep_waiting(
                "p1",
                &key,
                gen1,
                true,
                doc_outgoing(&older, &origin, "doc-wait", "first"),
            )
            .unwrap();
        assert!(store.get("p1", &key).is_none());
        // Owned by a living pane -> hidden from unowned_waiting until released.
        assert!(store.unowned_waiting("p1", &key).is_empty());

        // Second waiting entry (newer timestamp), plus a junk non-UUIDv7 suffix.
        let (gen2, _) = store.set_draft("p1", &key, Some(doc_draft("second", "1", Vec::new())));
        store
            .keep_waiting(
                "p1",
                &key,
                gen2,
                true,
                doc_outgoing(&newer, &origin, "doc-wait", "second"),
            )
            .unwrap();
        store.ensure_loaded("p1").entries.insert(
            format!("{}not-a-uuidv7", key.waiting_prefix()),
            Record {
                edit_gen: 0,
                draft: None,
                outgoing: Some(doc_outgoing("not-a-uuidv7", &origin, "doc-wait", "bad")),
                prior_may_have_arrived: false,
            },
        );
        assert!(store.release_waiting("p1", &key, &[newer.clone(), older.clone()]));
        let listed = store.unowned_waiting("p1", &key);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].0, older);
        assert_eq!(listed[1].0, newer);
        let first_out = listed[0].1.outgoing.as_ref().unwrap();
        assert_eq!(
            first_out.refused_reason.as_deref(),
            Some(WAITING_NOT_SENT_REASON)
        );
        assert!(!first_out.was_uncertain);
        assert!(listed[0].1.prior_may_have_arrived);
        assert!(!listed[1].1.prior_may_have_arrived);

        // Reload keeps was_uncertain false on waiting entries and clears live_waiting.
        flush_store(&mut store, "p1");
        let mut reopened = Store::with_dir(drafts_dir);
        let reloaded = reopened.unowned_waiting("p1", &key);
        assert_eq!(reloaded.len(), 2);
        assert!(!reloaded[0].1.outgoing.as_ref().unwrap().was_uncertain);
        assert!(reloaded[0].1.prior_may_have_arrived);

        // edit_waiting refuses when a newer draft exists, leaving both untouched.
        reopened.set_draft("p1", &key, Some(doc_draft("typing", "1", Vec::new())));
        assert!(
            reopened
                .edit_waiting("p1", &key, &older, doc_draft("first", "1", Vec::new()))
                .is_err()
        );
        assert_eq!(reopened.unowned_waiting("p1", &key).len(), 2);

        // Clearing the draft lets edit_waiting restore the text and prior_may_have_arrived.
        reopened.set_draft("p1", &key, None);
        let (_, prior) = reopened
            .edit_waiting("p1", &key, &older, doc_draft("first", "1", Vec::new()))
            .unwrap();
        assert!(prior);
        let restored = reopened.get("p1", &key).unwrap();
        assert_eq!(restored.draft, Some(doc_draft("first", "1", Vec::new())));
        assert!(restored.prior_may_have_arrived);
        assert_eq!(reopened.unowned_waiting("p1", &key).len(), 1);

        // edit_waiting still succeeds when the waiting entry is already gone (point 4').
        reopened.set_draft("p1", &key, None);
        let (_, prior_missing) = reopened
            .edit_waiting(
                "p1",
                &key,
                &older,
                doc_draft("first again", "1", Vec::new()),
            )
            .unwrap();
        assert!(!prior_missing);
        assert_eq!(
            reopened.get("p1", &key).unwrap().draft,
            Some(doc_draft("first again", "1", Vec::new()))
        );

        // discard_waiting removes the remaining waiting entry.
        assert!(reopened.discard_waiting("p1", &key, &newer));
        assert!(reopened.unowned_waiting("p1", &key).is_empty());
    }

    /// Edit looks at what another copy of the app did with a refused message
    /// first, or both would send it.
    #[test]
    fn a_refusal_that_another_copy_settled_is_not_there_to_clear() {
        let dir = tempfile::tempdir().expect("tempdir");
        let key = doc_key("doc-refused");
        let origin = identity("p1", "inst-1", "life-1");
        let req = make_v7(1_800_000_040_000);
        let out = doc_outgoing(&req, &origin, "doc-refused", "A");
        let [a, b] = two_copies(dir.path());
        let look = |store: &Mutex<Store>| {
            flush_profile_with(store, "p1", false, true, None).expect("read again");
        };
        {
            let mut a = a.lock().unwrap();
            a.mark_outgoing("p1", &key, out, None).unwrap();
            a.settle_refused("p1", &key, &req, None, Some("Too long."));
        }
        look(&a);
        look(&b);
        assert!(
            b.lock()
                .unwrap()
                .clear_outgoing("p1", &key, Some(&req), &[])
        );
        look(&b);
        look(&a);
        assert!(
            !a.lock()
                .unwrap()
                .clear_outgoing("p1", &key, Some(&req), &[])
        );
    }

    #[test]
    fn promote_waiting_two_copies_discard_and_busy_slot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drafts_dir = dir.path().join("drafts");
        let key = doc_key("doc-promo");
        let origin = identity("p1", "inst-1", "life-1");

        // (a) A writes waiting W; B loads, discards W and writes; A's promote is Err
        // and the outgoing slot stays empty.
        let req_w = make_v7(1_800_000_010_000);
        let out_w = doc_outgoing(&req_w, &origin, "doc-promo", "W");
        let copy_a = Mutex::new(Store::with_dir(drafts_dir.clone()));
        {
            let mut a = copy_a.lock().unwrap();
            let (g, _) = a.set_draft("p1", &key, Some(doc_draft("W", "1", Vec::new())));
            a.keep_waiting("p1", &key, g, true, out_w.clone()).unwrap();
        }
        flush_store_checked(&copy_a, "p1", None).expect("A writes W");

        let copy_b = Mutex::new(Store::with_dir(drafts_dir.clone()));
        assert_eq!(copy_b.lock().unwrap().unowned_waiting("p1", &key).len(), 1);
        assert!(copy_b.lock().unwrap().discard_waiting("p1", &key, &req_w));
        flush_store_checked(&copy_b, "p1", None).expect("B writes discard");

        let err = promote_waiting_with(&copy_a, "p1", &key, &req_w, out_w).unwrap_err();
        assert!(err.contains("already sent or discarded elsewhere"), "{err}");
        let mut check_a = Store::with_dir(drafts_dir.clone());
        assert!(check_a.get("p1", &key).is_none());
        assert!(check_a.unowned_waiting("p1", &key).is_empty());

        // (b) X is only in A's memory (never written); B puts Y in the outgoing slot on disk;
        // A's promote is Err, A saves, reload: X is still there as a waiting entry, Y untouched.
        let [a, b] = two_copies(dir.path());
        let key2 = doc_key("doc-busy");
        let req_x = make_v7(1_800_000_020_000);
        let req_y = make_v7(1_800_000_030_000);
        let out_x = doc_outgoing(&req_x, &origin, "doc-busy", "X");
        let out_y = doc_outgoing(&req_y, &origin, "doc-busy", "Y");

        b.lock()
            .unwrap()
            .mark_outgoing("p1", &key2, out_y.clone(), None)
            .unwrap();
        flush_store_checked(&b, "p1", Some((&key2, &req_y, &out_y.payload))).expect("B writes Y");

        {
            let mut guard_a = a.lock().unwrap();
            let (g, _) = guard_a.set_draft("p1", &key2, Some(doc_draft("X", "1", Vec::new())));
            guard_a
                .keep_waiting("p1", &key2, g, true, out_x.clone())
                .unwrap();
        }
        assert!(promote_waiting_with(&a, "p1", &key2, &req_x, out_x).is_err());
        assert!(a.lock().unwrap().profiles["p1"].dirty);
        flush_store_checked(&a, "p1", None).expect("A saves X after Err");

        let mut reloaded = Store::with_dir(drafts_dir.clone());
        let waiting = reloaded.unowned_waiting("p1", &key2);
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].0, req_x);
        assert_eq!(
            reloaded
                .get("p1", &key2)
                .and_then(|r| r.outgoing)
                .map(|o| o.request_id),
            Some(req_y.clone())
        );

        // Promoting our own waiting entry returns Ok even when an unrelated key is held,
        // and transfers prior_may_have_arrived back onto the discussion record.
        let [c, d] = two_copies(dir.path());
        let other = doc_key("doc-held-other");
        let mine = doc_key("doc-mine");
        let req_o1 = make_v7(1_800_000_040_000);
        let req_o2 = make_v7(1_800_000_050_000);
        let req_m = make_v7(1_800_000_060_000);
        let out_o1 = doc_outgoing(&req_o1, &origin, "doc-held-other", "O1");
        let out_o2 = doc_outgoing(&req_o2, &origin, "doc-held-other", "O2");
        let out_m = doc_outgoing(&req_m, &origin, "doc-mine", "M");
        d.lock()
            .unwrap()
            .mark_outgoing("p1", &other, out_o1.clone(), None)
            .unwrap();
        flush_store_checked(&d, "p1", Some((&other, &req_o1, &out_o1.payload))).unwrap();
        {
            let mut gc = c.lock().unwrap();
            gc.mark_outgoing("p1", &other, out_o2, None).unwrap();
            let orig_m = make_v7(1_800_000_055_000);
            gc.mark_outgoing(
                "p1",
                &mine,
                doc_outgoing(&orig_m, &origin, "doc-mine", "orig"),
                None,
            )
            .unwrap();
            let (gm, _) = gc
                .edit_uncertain("p1", &mine, &orig_m, doc_draft("M", "1", Vec::new()))
                .unwrap();
            gc.keep_waiting("p1", &mine, gm, true, out_m.clone())
                .unwrap();
        }
        promote_waiting_with(&c, "p1", &mine, &req_m, out_m).expect("own promotion succeeds");
        assert!(c.lock().unwrap().profiles["p1"].dirty);
        let mine_rec = c.lock().unwrap().get("p1", &mine).unwrap();
        assert_eq!(
            mine_rec.outgoing.as_ref().map(|o| o.request_id.as_str()),
            Some(req_m.as_str())
        );
        assert!(mine_rec.prior_may_have_arrived);
        assert!(c.lock().unwrap().unowned_waiting("p1", &mine).is_empty());
    }
}
