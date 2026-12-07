//! Shares of one Document or Sheet revision over a connection, the owner's
//! alone. A share is a snapshot sent end to end encrypted; an incoming
//! share's title and content are the peer's, data never instructions.
use super::{AddError, Connection, Direction, Error, Generation, ROOT, page_path, segment};
use crate::origin::Origin;
use crate::profiles::{added, successful};
use crate::views::DocumentMetadata;
use serde::Deserialize;
use serde_json::{Value, json};

/// A share's content is at most 2 MiB as sent; its reply carries that
/// content as JSON beside the share's record, so it has room to spare.
const SHARE_LIMIT: usize = 4 * 1024 * 1024;

/// What a keep says when Agent Backbone had no room for another Document or
/// Sheet and gave no reason of its own.
pub const NO_ROOM: &str =
    "Agent Backbone has no room for another document or sheet. Make room, then keep it again.";

/// What a keep as a Sheet says when the agent named is not registered here.
pub const NO_AGENT: &str = "That agent is not registered on this profile any more.";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// What a share holds.
pub enum ShareKind {
    /// One Document revision's HTML.
    Document,
    /// One Sheet revision's workbook and the values its sender showed.
    Sheet,
    /// A kind this client does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Where a share is. A sender's share never reads `receiving` or
/// `pending_review`; only a sender's reads `queued`, `sending`, `arrived`
/// and `outcome_unknown`.
pub enum ShareState {
    /// From the peer, whole, waiting for the owner to keep or decline it.
    PendingReview,
    /// The owner's, waiting to leave.
    Queued,
    /// The owner's, leaving in parts.
    Sending,
    /// The owner's, whole at the peer's home, not yet kept or declined.
    Arrived,
    /// From the peer, arriving in parts.
    Receiving,
    /// Kept by the recipient.
    Kept,
    /// Declined by the recipient.
    Declined,
    /// The recipient's home had no room for it; see the reason.
    Refused,
    /// It did not arrive whole and checked; see the reason.
    Failed,
    /// No one decided before it lapsed.
    Expired,
    /// Not every part arrived in time; see the reason.
    NotDelivered,
    /// No final word reached this home, and some may have reached the peer.
    OutcomeUnknown,
    /// Its connection stopped before it ended.
    Revoked,
    /// A state this client does not know: shown alone.
    #[serde(other)]
    Unknown,
}

impl ShareState {
    /// Whether nothing more will happen to the share.
    pub fn ended(self) -> bool {
        matches!(
            self,
            Self::Kept
                | Self::Declined
                | Self::Refused
                | Self::Failed
                | Self::Expired
                | Self::NotDelivered
                | Self::OutcomeUnknown
                | Self::Revoked
        )
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Why a share failed, was refused or was not delivered.
pub enum ShareReason {
    /// Its parts did not make the bytes its offer named.
    DigestMismatch,
    /// A part was out of form.
    BadChunk,
    /// Its content was not a Document or Sheet the home could read.
    BadContent,
    /// Too many shares waited for review at the recipient.
    ReviewFull,
    /// Too many shares were arriving at the recipient at once.
    ReceivingFull,
    /// The recipient held too much already.
    StorageFull,
    /// Not every part reached the recipient in time.
    Incomplete,
    /// This home could not send every part in time.
    NotUploaded,
    /// A reason this client does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
/// The revision an outgoing share was made of, on this home.
pub enum ShareSource {
    /// A Document revision.
    Document {
        /// Its revision ID.
        document_revision_id: i64,
    },
    /// A Sheet revision.
    Sheet {
        /// The Sheet.
        sheet_id: String,
        /// Its revision.
        sheet_revision_id: String,
    },
    /// A source of a kind this client does not know.
    Unknown {},
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
/// One share, in either direction.
pub struct Share {
    /// The connection it travels over.
    pub connection: Generation,
    /// Its ID within that connection.
    pub share_id: String,
    /// From the owner, or from the peer.
    pub direction: Direction,
    /// What it holds.
    pub kind: ShareKind,
    /// Its title; the peer's on an incoming share.
    pub title: String,
    /// The size of its content, at most 2 MiB.
    pub size_bytes: u64,
    /// The SHA-256 of the content as sent, which its home checked.
    pub content_sha256: String,
    /// Where it is.
    pub state: ShareState,
    /// Why it failed, was refused or was not delivered.
    pub reason: Option<ShareReason>,
    /// The revision an outgoing share was made of.
    pub source: Option<ShareSource>,
    /// When the owner or the peer shared it.
    pub submitted_at: String,
    /// When it lapses unless it ended.
    pub expires_at: String,
    /// When an incoming share began to wait for review.
    pub review_arrival: Option<String>,
    /// When it ended.
    pub ended_at: Option<String>,
    /// What the owner kept an incoming share as, once they did.
    #[serde(default, deserialize_with = "kept_as")]
    pub kept_as: Option<KeptAs>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
/// The Document or Sheet a share was kept as.
pub enum KeptAs {
    /// A Document of the owner's.
    Document {
        /// Its stable root.
        document_id: String,
    },
    /// A Sheet owned by one of the owner's agents.
    Sheet {
        /// The Sheet.
        sheet_id: String,
    },
    /// A kind this client does not know, or one out of form: shown as
    /// nothing.
    #[serde(other)]
    Unknown,
}

/// Read `kept_as` so that one out of form never makes the share unreadable.
fn kept_as<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<KeptAs>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.map(|value| serde_json::from_value(value).unwrap_or(KeptAs::Unknown)))
}

/// The Document or Sheet revision a keep made, or the first keep made, read
/// as it stands now.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", content = "record", rename_all = "snake_case")]
pub enum Kept {
    /// A Document authored by the operator.
    Document(Box<DocumentMetadata>),
    /// A Sheet owned by the agent the first keep named.
    Sheet(Box<crate::sheets::Record>),
}

impl Kept {
    fn origin(&self) -> Option<&Origin> {
        match self {
            Self::Document(document) => document.origin.as_ref(),
            Self::Sheet(sheet) => sheet.origin.as_ref(),
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Document(document) => document.valid(),
            Self::Sheet(sheet) => sheet.valid(),
        }
    }
}

/// Why keeping a share as the owner's own did not happen.
#[derive(Debug)]
pub enum KeepError {
    /// The service's reason, written for the person.
    Refused(String),
    /// The calculator was busy with another Sheet. Send it again under a
    /// new request key.
    Busy,
    /// The connection failed, or the service gave no reason; send it again
    /// under the same request key.
    Connection(Error),
}

impl From<Error> for KeepError {
    fn from(error: Error) -> Self {
        Self::Connection(error)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
/// What a share holds, while its home still does.
pub enum ShareContent {
    /// A Document's HTML: the peer's, shown only in a reader that runs
    /// nothing.
    Document {
        /// The HTML as sent.
        html: String,
    },
    /// A Sheet's workbook and the values its sender's home showed; never
    /// calculated again here.
    Sheet(Value),
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
/// One share with its content, while its home holds it.
pub struct ShareDetail {
    /// The share.
    #[serde(flatten)]
    pub share: Share,
    /// Its content; absent once the home dropped it.
    pub content: Option<ShareContent>,
}

#[derive(Clone, Debug, Deserialize)]
/// One page of a connection's shares, newest first.
pub struct SharePage {
    /// The shares, newest first.
    pub items: Vec<Share>,
    /// The cursor to the older page.
    pub older: Option<String>,
}

/// The revision the owner shares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shared<'a> {
    /// A Document revision.
    Document {
        /// Its revision ID.
        revision_id: i64,
    },
    /// A Sheet's current revision, or `revision_id`.
    Sheet {
        /// The Sheet.
        sheet_id: &'a str,
        /// Another revision than its current one.
        revision_id: Option<&'a str>,
    },
}

/// The owner keeps or declines a share from the peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Keep it.
    Keep,
    /// Decline it.
    Decline,
}

impl Connection {
    fn share_path(&self, generation: &str, share_id: Option<&str>) -> Result<String, Error> {
        let path = format!("{ROOT}/{}/shares", segment(generation)?);
        Ok(match share_id {
            Some(id) => format!("{path}/{}", segment(id)?),
            None => path,
        })
    }

    /// Read one page of the connection `generation`'s shares, both
    /// directions, newest first, and check that each is of it.
    pub fn peer_shares(&self, generation: &str, before: Option<&str>) -> Result<SharePage, Error> {
        let path = self.share_path(generation, None)?;
        let page: SharePage = self.read_peer(page_path(path, before))?;
        if page
            .items
            .iter()
            .any(|share| share.connection.generation != generation)
        {
            return Err(Error::BindingMismatch);
        }
        Ok(page)
    }

    /// Read one share with its content, while this home holds it.
    pub fn peer_share(&self, generation: &str, share_id: &str) -> Result<ShareDetail, Error> {
        let path = self.share_path(generation, Some(share_id))?;
        let detail: ShareDetail = self.read_peer_within(path, SHARE_LIMIT)?;
        if detail.share.connection.generation != generation || detail.share.share_id != share_id {
            return Err(Error::BindingMismatch);
        }
        Ok(detail)
    }

    /// Share `revision` with the connection `generation`, under the request
    /// key the caller keeps for a retry. A refusal keeps the service's
    /// reason, written for the person.
    pub fn share_with_peer(
        &self,
        generation: &str,
        revision: &Shared<'_>,
        key: &str,
    ) -> Result<Share, AddError> {
        let body = match revision {
            Shared::Document { revision_id } => json!({"document": {"revision_id": revision_id}}),
            Shared::Sheet {
                sheet_id,
                revision_id: Some(revision),
            } => json!({"sheet": {"sheet_id": sheet_id, "revision_id": revision}}),
            Shared::Sheet {
                sheet_id,
                revision_id: None,
            } => json!({"sheet": {"sheet_id": sheet_id}}),
        };
        self.change_peer("POST", self.share_path(generation, None)?, body, key)
    }

    /// Keep or decline the peer's share `share_id`.
    pub fn review_peer_share(
        &self,
        generation: &str,
        share_id: &str,
        verdict: Verdict,
        key: &str,
    ) -> Result<Share, AddError> {
        let decision = match verdict {
            Verdict::Keep => "pass",
            Verdict::Decline => "decline",
        };
        let path = format!("{}/review", self.share_path(generation, Some(share_id))?);
        self.change_peer("POST", path, json!({"decision": decision}), key)
    }

    /// Make the kept incoming share `share_id` one of the owner's own: a
    /// Document when `owner` is `None`, a Sheet owned by the agent `owner`
    /// otherwise. Keeping it again answers the revision the first keep made.
    pub fn keep_peer_share_as(
        &self,
        generation: &str,
        share_id: &str,
        owner: Option<&str>,
        key: &str,
    ) -> Result<Kept, KeepError> {
        let path = format!("{}/keep-as", self.share_path(generation, Some(share_id))?);
        let body = match owner {
            Some(agent) => json!({"agent": agent}),
            None => json!({}),
        };
        let response = self.send_peer("POST", &path, &body, key)?;
        if response.status == 503 && code(&response.body) == Some("calculation_busy") {
            return Err(KeepError::Busy);
        }
        // A refusal, including 507 over the Document or Sheet limits: it
        // stored nothing, so it is said, never retried under the same key.
        if (400..500).contains(&response.status) || response.status == 507 {
            return Err(match added(&response) {
                Err(AddError::Refused(reason)) => KeepError::Refused(reason),
                Err(AddError::Connection(Error::Refused(507))) => {
                    KeepError::Refused(NO_ROOM.into())
                }
                // The agent named is not registered here, said without a reason.
                Err(AddError::Connection(Error::Refused(404))) if owner.is_some() => {
                    KeepError::Refused(NO_AGENT.into())
                }
                Err(AddError::Connection(error)) => KeepError::Connection(error),
                Ok(()) => KeepError::Connection(Error::Invalid),
            });
        }
        successful(&response)?;
        let kept: Kept = serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        // The record must be one this share made, of this connection.
        let of_this = kept
            .origin()
            .and_then(Origin::share)
            .is_some_and(|(connection, id)| connection.generation == generation && id == share_id);
        // A Document answers a keep that named no agent, a Sheet one that did.
        let as_asked = matches!(
            (&kept, owner),
            (Kept::Document(_), None) | (Kept::Sheet(_), Some(_))
        );
        if !kept.valid() || !as_asked {
            return Err(Error::Invalid.into());
        }
        if !of_this {
            return Err(Error::BindingMismatch.into());
        }
        Ok(kept)
    }

    /// Delete the peer's share `share_id`, once it was kept or ended.
    pub fn delete_peer_share(
        &self,
        generation: &str,
        share_id: &str,
        key: &str,
    ) -> Result<(), AddError> {
        let path = self.share_path(generation, Some(share_id))?;
        let response = self.send_peer_without_body("DELETE", &path, key)?;
        if (400..500).contains(&response.status) {
            added(&response)?;
        }
        successful(&response)?;
        Ok(())
    }
}

/// The service's code for a refusal.
fn code(body: &[u8]) -> Option<&'static str> {
    let refusal: Value = serde_json::from_slice(body).ok()?;
    match refusal["detail"]["code"].as_str()? {
        "calculation_busy" => Some("calculation_busy"),
        _ => None,
    }
}
