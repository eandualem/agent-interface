//! Peer invitations, review and delivery history on the owner's profile socket.
use super::{AddError, Connection, Error, added, successful, valid_id};
use crate::{RESPONSE_LIMIT, views::encode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

mod shares;
pub use shares::{
    KeepError, Kept, KeptAs, Share, ShareKind, SharePage, ShareReason, ShareSource, ShareState,
    Shared, Verdict,
};
#[cfg(test)]
pub(crate) use shares::{NO_AGENT, NO_ROOM};

const ROOT: &str = "/api/peer-connections";

#[derive(Clone, Debug, Deserialize, PartialEq)]
/// The local identity, invitations, generations and number of messages awaiting review.
pub struct Overview {
    /// The full shareable identity of the local profile.
    pub local_id: String,
    /// Outstanding and retained invitations.
    pub invitations: Vec<Invitation>,
    /// Accepted generations, including locally revoked ones.
    pub connections: Vec<Peer>,
    /// Total number of messages waiting for local review.
    pub pending_reviews: usize,
    /// Shares from peers waiting for the owner to keep or decline them;
    /// absent before services shared revisions.
    #[serde(default)]
    pub pending_share_reviews: usize,
    /// Whether the relay serves this profile; absent on services from
    /// before it, and read as absent when out of form.
    #[serde(default, deserialize_with = "lenient")]
    pub relay: Option<Relay>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
/// Whether the relay serves the profile, as the service last saw it.
pub struct Relay {
    /// `ok`, a licence state, `unreachable` or `refused`, verbatim.
    pub state: String,
    /// One plain sentence for the owner saying what stands and what to do;
    /// null while `ok`.
    #[serde(default)]
    pub note: Option<String>,
    /// The relay's refusal code the state stands on; null for `ok` and
    /// `unreachable`.
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
/// One invitation, retained by its stable request ID after the answer.
pub struct Invitation {
    /// Stable service ID of this invitation.
    pub request_id: String,
    /// Full shareable identity of the external profile.
    pub peer_id: String,
    /// Optional self-reported name from the remote profile.
    pub display_name: Option<String>,
    /// Direction relative to the local profile.
    pub direction: Direction,
    /// Service timestamp when the invitation or message expires.
    pub expires_at: String,
    /// Service state, retained verbatim for forward compatibility.
    pub state: String,
    /// Why an `expired` request ended; absent on older services, on requests
    /// without evidence, and on every non-expired request. Read as absent when
    /// out of form.
    #[serde(default, deserialize_with = "lenient")]
    pub ended: Option<RequestEnded>,
    /// The generation issued on acceptance.
    pub generation: Option<String>,
    /// When this home sent or received it; absent on services from before
    /// request times.
    #[serde(default)]
    pub requested_at: Option<String>,
    /// When this home recorded it accepted, declined or withdrawn; null
    /// while pending, once expired, and where no home kept the time.
    #[serde(default)]
    pub answered_at: Option<String>,
    /// How far a pending request this profile sent is on its way to the
    /// relay; null on one received and on one no longer waiting.
    #[serde(default, deserialize_with = "lenient")]
    pub delivery: Option<Delivery>,
    /// The owner's own name for that profile, shown in place of
    /// `display_name` when set.
    #[serde(default)]
    pub local_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
/// Why an `expired` request ended, when the service kept a reason.
pub struct RequestEnded {
    /// What ended the request.
    pub reason: RequestEndReason,
    /// Permanent refusal detail; only present for `Refused`, currently only
    /// `payload_too_large`.
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Why an `expired` request ended.
pub enum RequestEndReason {
    /// The request's deadline passed without an answer.
    Lapsed,
    /// Another request between the profiles took its place.
    Superseded,
    /// The relay permanently refused the request.
    Refused,
    /// A reason this client does not know.
    #[serde(other)]
    Unknown,
}

impl Invitation {
    /// The name to show: the owner's own, else the one the profile gave.
    pub fn name(&self) -> Option<&str> {
        self.local_name.as_deref().or(self.display_name.as_deref())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
/// A sent request's way to the relay.
pub struct Delivery {
    /// How far it is.
    pub state: DeliveryState,
    /// While retrying: the relay's refusal code, or `unreachable` when no
    /// relay answered.
    #[serde(default)]
    pub code: Option<String>,
    /// While retrying: when the next try is due. One in the past means a
    /// try is under way or due, not a failure.
    #[serde(default)]
    pub retry_at: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// How far a sent request is on its way to the relay.
pub enum DeliveryState {
    /// Before a first try ends.
    Sending,
    /// A try failed; another is due at `retry_at`.
    Retrying,
    /// The relay holds it for the other profile.
    Sent,
    /// A state this client does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize)]
/// The invitation after an answer and its newly established generation, if accepted.
pub struct Answer {
    /// The answered invitation.
    pub invitation: Invitation,
    /// The generation to which this record belongs.
    pub connection: Option<Peer>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
/// An accepted relationship between two profiles, distinct from any earlier connection.
pub struct Generation {
    /// Full shareable identity of the external profile.
    pub peer_id: String,
    /// The generation issued on acceptance.
    pub generation: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
/// Current service state and per-direction delivery gates for a generation.
pub struct Peer {
    /// The generation to which this record belongs.
    pub connection: Generation,
    /// Optional self-reported name from the remote profile.
    pub display_name: Option<String>,
    /// Service state, retained verbatim for forward compatibility.
    pub state: String,
    /// Current delivery policy in both directions.
    pub gates: Gates,
    /// The relay's lasting refusal of a local disconnect, only while the
    /// state is `revocation_pending`.
    pub revocation_failure: Option<RevocationFailure>,
    /// Why the connection ended, for the few endings the service explains;
    /// absent for every other ending, and on services from before it.
    #[serde(default, deserialize_with = "lenient")]
    pub disconnect_reason: Option<DisconnectReason>,
    /// The newest message in either direction; null while it has none, and
    /// absent on services from before connection times.
    #[serde(default)]
    pub last_message_at: Option<String>,
    /// When this home first recorded it no longer connected; null while
    /// connected.
    #[serde(default)]
    pub ended_at: Option<String>,
    /// Who ended it; null while connected, and when no one did or no home
    /// kept it.
    #[serde(default, deserialize_with = "lenient")]
    pub ended_by: Option<EndedBy>,
    /// The owner's own name for that profile, shown in place of
    /// `display_name` when set.
    #[serde(default)]
    pub local_name: Option<String>,
}

impl Peer {
    /// The name to show: the owner's own, else the one the profile gave.
    pub fn name(&self) -> Option<&str> {
        self.local_name.as_deref().or(self.display_name.as_deref())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Who ended a connection.
pub enum EndedBy {
    /// This profile's owner disconnected.
    Local,
    /// The other profile's owner disconnected, or withdrew a request this
    /// profile had accepted.
    Peer,
    /// The relay forgot it.
    Relay,
    /// A value this client does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
/// The owner's own name for a profile, as the service keeps it.
pub struct Renamed {
    /// The profile's connection ID.
    pub peer_id: String,
    /// The name kept, or null once cleared.
    pub local_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
/// Why a connection ended, as the service explains it to the owner.
pub struct DisconnectReason {
    /// What ended it, from a closed set that may grow.
    pub code: DisconnectCode,
    /// One plain sentence for the owner saying what to do.
    pub note: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// The endings the service explains.
pub enum DisconnectCode {
    /// The relay no longer knew the connection: it went unused too long, or
    /// the relay changed. Only a new connection request connects again.
    RelayForgot,
    /// A code this client does not know: its note is shown, with no action.
    #[serde(other)]
    Unknown,
}

/// Read an optional part so that one out of form never makes the record
/// holding it unreadable: it reads as none.
fn lenient<'de, D: serde::Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
/// Why the relay refused to carry a disconnect to the other profile.
pub struct RevocationFailure {
    /// Verbatim relay refusal code.
    pub code: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Direction relative to the profile that owns this socket.
pub enum Direction {
    /// From the remote agent.
    Incoming,
    /// From the local agent.
    Outgoing,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// The rule applied to future messages in one direction.
pub enum Policy {
    /// Pass future messages without owner review.
    Auto,
    /// Hold future messages for owner review.
    Review,
    /// An unfamiliar service policy, readable but never written by this client.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
/// Independent incoming and outgoing delivery rules.
pub struct Gates {
    /// Policy for messages addressed to the local agent.
    pub incoming: Policy,
    /// Policy for messages sent by the local agent.
    pub outgoing: Policy,
}

#[derive(Clone, Debug, Deserialize)]
/// One oldest-first page, with a cursor for the preceding page.
pub struct Page<T> {
    /// Records ordered oldest first within this page.
    pub items: Vec<T>,
    /// Opaque cursor to the preceding page.
    pub older: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
/// Immutable message bytes, their transport state and any terminal receipt.
pub struct Message {
    /// The generation to which this record belongs.
    pub connection: Generation,
    /// Stable message ID within its generation.
    pub message_id: String,
    /// Direction relative to the local profile.
    pub direction: Direction,
    /// The complete immutable message text.
    pub text: String,
    /// Original submission timestamp from the service.
    pub submitted_at: String,
    /// Service timestamp when the invitation or message expires.
    pub expires_at: String,
    /// Service state, retained verbatim for forward compatibility.
    pub state: String,
    /// Evidence of final delivery or remote decline.
    pub receipt: Receipt,
    /// Upload refusal and retry time, when provided.
    pub upload_failure: Option<UploadFailure>,
    /// Which draft an outgoing message is, 1 for a first draft; absent on
    /// incoming messages and on older records.
    pub revision: Option<u32>,
    /// The local orchestrator that sent an outgoing message, or the agent an
    /// incoming one was handed to; absent until it was, and on older records.
    pub local_agent: Option<String>,
    /// When the local owner passed, declined or asked for a revision; absent
    /// for an automatic pass, while the message waits, and on older records.
    pub decided_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
/// One oldest-first history page with the connection's events in its span.
pub struct History {
    /// Messages ordered oldest first within this page.
    pub items: Vec<Message>,
    /// Opaque cursor to the preceding page.
    pub older: Option<String>,
    /// Events ordered oldest first; absent when the page has none.
    #[serde(default)]
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Deserialize)]
/// Something that happened to a connection, at a time on this profile's clock.
pub struct Event {
    /// Stable event ID within its generation.
    pub id: u64,
    /// When it happened.
    pub at: String,
    /// What happened.
    #[serde(flatten)]
    pub kind: EventKind,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
/// The kinds of connection event.
pub enum EventKind {
    /// The connection was established.
    Connected,
    /// The owner changed one direction's gate.
    GateChanged {
        /// The direction changed.
        direction: Direction,
        /// The policy before.
        from: Policy,
        /// The policy after.
        to: Policy,
    },
    /// The owner sent an outgoing draft back with a note.
    RevisionRequested {
        /// The draft sent back.
        message_id: String,
        /// The owner's note.
        note: String,
    },
    /// The local owner asked to disconnect.
    DisconnectRequested,
    /// The relay no longer knew the connection, which then ended.
    RelayForgot,
    /// The connection ended.
    Disconnected,
    /// A kind this client does not know.
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize)]
/// The service’s reason for declining an upload attempt.
pub struct UploadFailure {
    /// Verbatim service reason.
    pub code: String,
    /// Service retry timestamp when known.
    pub retry_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
/// What the service knows about the final delivery decision.
pub enum Receipt {
    /// No terminal outcome has been established.
    Missing,
    /// Dispatch may already have happened.
    Uncertain,
    /// The service recorded a terminal outcome.
    Confirmed {
        /// Verbatim terminal outcome.
        outcome: String,
        /// When the terminal receipt was recorded.
        recorded_at: String,
    },
}

#[derive(Clone, Debug, Deserialize)]
/// One page of what waits for the owner: messages oldest first, and on the
/// first page every share from a peer waiting to be kept or declined.
pub struct Reviews {
    /// Messages ordered oldest first within this page.
    pub items: Vec<Review>,
    /// Opaque cursor to the preceding page.
    pub older: Option<String>,
    /// Shares waiting, oldest first; only on the first page, and absent
    /// before services shared revisions.
    #[serde(default)]
    pub shares: Vec<Share>,
}

#[derive(Clone, Debug, Deserialize)]
/// An item held for owner review, ordered by local arrival.
pub struct Review {
    /// The complete message awaiting review.
    pub message: Message,
    /// When this message entered the local review queue.
    pub queued_at: String,
}

/// The owner’s explicit decision on one immutable message.
pub enum Decision<'a> {
    /// Release this message unchanged.
    Pass,
    /// Decline this message.
    Decline,
    /// Return an outgoing draft to the local agent with a note.
    Revise(&'a str),
}

/// Outcome of a peer review request, distinguishing `409 request_conflict`
/// from ordinary refusals and transport errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewError {
    /// HTTP 409 with `detail.code == "request_conflict"`.
    RequestConflict(String),
    /// Any other refusal, Pro gate, or connection error.
    Other(AddError),
}

impl From<AddError> for ReviewError {
    fn from(error: AddError) -> Self {
        Self::Other(error)
    }
}

impl From<Error> for ReviewError {
    fn from(error: Error) -> Self {
        Self::Other(AddError::Connection(error))
    }
}

fn segment(value: &str) -> Result<String, Error> {
    if !valid_id(value) || matches!(value, "." | "..") {
        return Err(Error::Invalid);
    }
    Ok(encode(value))
}

fn page_path(path: String, before: Option<&str>) -> String {
    match before {
        Some(cursor) => format!("{path}?before={}", encode(cursor)),
        None => path,
    }
}

impl Connection {
    fn read_peer<T: DeserializeOwned>(&self, path: String) -> Result<T, Error> {
        let response = self.response(&path, None, RESPONSE_LIMIT)?;
        successful(&response)?;
        serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)
    }

    // The caller retains the same key and payload across an uncertain reply.
    /// A change the service refuses (4xx) keeps its reason, written for the
    /// person; a server error keeps its status, so the change can be retried.
    fn change_peer<T: DeserializeOwned>(
        &self,
        method: &'static str,
        path: String,
        body: Value,
        key: &str,
    ) -> Result<T, AddError> {
        let response = self.send_peer(method, &path, &body, key)?;
        if (400..500).contains(&response.status) {
            added(&response)?;
        }
        successful(&response)?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    fn send_peer(
        &self,
        method: &'static str,
        path: &str,
        body: &Value,
        key: &str,
    ) -> Result<crate::transport::local::Response, Error> {
        if !valid_id(key) || key.len() > 1024 {
            return Err(Error::Invalid);
        }
        let body = serde_json::to_vec(body).map_err(|_| Error::Invalid)?;
        self.write(method, path, Some(body), Some(key))
    }

    fn send_peer_without_body(
        &self,
        method: &'static str,
        path: &str,
        key: &str,
    ) -> Result<crate::transport::local::Response, Error> {
        if !valid_id(key) || key.len() > 1024 {
            return Err(Error::Invalid);
        }
        self.write(method, path, None, Some(key))
    }

    /// A connection request keeps the service's reason only for a conflict, an
    /// invalid request or a refusal for want of Pro; any other refusal, such
    /// as a 404 from a service without the route, keeps its status.
    fn request_peer<T: DeserializeOwned>(
        &self,
        path: String,
        body: Value,
        key: &str,
    ) -> Result<T, AddError> {
        let response = self.send_peer("POST", &path, &body, key)?;
        let pro = response.status == 403
            && crate::pro::Refusal::parse(&response.body)
                .is_some_and(|refusal| refusal.pro_required().is_some());
        if matches!(response.status, 409 | 422) || pro {
            added(&response)?;
        }
        successful(&response)?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Read the owner’s identity, invitations, generations and review badge.
    pub fn peer_overview(&self) -> Result<Overview, Error> {
        self.read_peer(ROOT.into())
    }

    /// Read one history page and verify that every message belongs to the selected generation.
    pub fn peer_history(
        &self,
        generation: &Generation,
        before: Option<&str>,
    ) -> Result<History, Error> {
        let path = format!("{ROOT}/{}/history", segment(&generation.generation)?);
        let page: History = self.read_peer(page_path(path, before))?;
        if page.items.iter().any(|m| &m.connection != generation) {
            return Err(Error::BindingMismatch);
        }
        Ok(page)
    }

    /// Read the local owner’s pending reviews in queue order.
    pub fn peer_reviews(&self, before: Option<&str>) -> Result<Reviews, Error> {
        self.read_peer(page_path(format!("{ROOT}/reviews"), before))
    }

    /// Send an invitation under an idempotency key retained by the caller,
    /// with the owner's own name for that profile when given.
    pub fn invite_peer(
        &self,
        id: &str,
        name: Option<&str>,
        key: &str,
    ) -> Result<Invitation, AddError> {
        let mut body = json!({"peer_id":id});
        if let Some(name) = name {
            body["local_name"] = name.into();
        }
        self.request_peer(format!("{ROOT}/requests"), body, key)
    }

    /// Accept or decline an invitation under its request ID. An acceptance
    /// may name the profile; a decline keeps no name.
    pub fn answer_peer(
        &self,
        id: &str,
        accept: bool,
        name: Option<&str>,
        key: &str,
    ) -> Result<Answer, AddError> {
        let path = format!("{ROOT}/requests/{}/answer", segment(id)?);
        let mut body = json!({"action":if accept {"accept"} else {"decline"}});
        if let (true, Some(name)) = (accept, name) {
            body["local_name"] = name.into();
        }
        self.request_peer(path, body, key)
    }

    /// Withdraw a request this profile sent while it waits for its answer.
    /// A repeat under the same key returns the stored answer.
    pub fn withdraw_peer_request(&self, id: &str, key: &str) -> Result<Invitation, AddError> {
        let path = format!("{ROOT}/requests/{}/withdraw", segment(id)?);
        let response = self.send_peer_without_body("POST", &path, key)?;
        if (400..500).contains(&response.status) {
            added(&response)?;
        }
        successful(&response)?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Set the owner's own name for a profile, or clear it with `None`.
    pub fn rename_peer(
        &self,
        peer_id: &str,
        name: Option<&str>,
        key: &str,
    ) -> Result<Renamed, AddError> {
        let path = format!("{ROOT}/peers/{}", segment(peer_id)?);
        self.change_peer("PATCH", path, json!({"local_name":name}), key)
    }

    /// Change one direction; messages already in review retain their original decision requirement.
    pub fn set_peer_gate(
        &self,
        generation: &str,
        direction: Direction,
        policy: Policy,
        key: &str,
    ) -> Result<Peer, AddError> {
        if policy == Policy::Unknown {
            return Err(Error::Invalid.into());
        }
        let path = format!("{ROOT}/{}/gates", segment(generation)?);
        self.change_peer(
            "PATCH",
            path,
            json!({"direction":direction,"policy":policy}),
            key,
        )
    }

    /// Apply an explicit review action without changing or resending the original text,
    /// distinguishing an exact `409` `detail.code == "request_conflict"` from ordinary refusals.
    pub fn review_peer_message(
        &self,
        message: &Message,
        decision: Decision<'_>,
        key: &str,
    ) -> Result<Message, ReviewError> {
        if message.state != "pending_review" {
            return Err(Error::Invalid.into());
        }
        let body = match decision {
            Decision::Pass => json!({"action":"pass"}),
            Decision::Decline => json!({"action":"decline"}),
            Decision::Revise(note)
                if message.direction == Direction::Outgoing && !note.trim().is_empty() =>
            {
                json!({"action":"ask_to_revise","note":note})
            }
            Decision::Revise(_) => return Err(Error::Invalid.into()),
        };
        let path = format!(
            "{ROOT}/{}/messages/{}/review",
            segment(&message.connection.generation)?,
            segment(&message.message_id)?
        );
        let response = self.send_peer("POST", &path, &body, key)?;
        if response.status == 409
            && let Ok(refusal) = serde_json::from_slice::<Value>(&response.body)
            && refusal["detail"]["code"].as_str() == Some("request_conflict")
        {
            let message = refusal["detail"]["message"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            return Err(ReviewError::RequestConflict(message));
        }
        if (400..500).contains(&response.status) {
            added(&response)?;
        }
        successful(&response)?;
        Ok(serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?)
    }

    /// Remove a request that was declined, expired or withdrawn from this
    /// home's list. One already gone counts as removed.
    pub fn remove_peer_request(&self, id: &str, key: &str) -> Result<(), AddError> {
        self.remove_peer_record(&format!("{ROOT}/requests/{}", segment(id)?), key)
    }

    /// Remove a disconnected connection from this home's list, with the
    /// request that formed it, its messages, shares and history. One already
    /// gone counts as removed.
    pub fn remove_peer(&self, generation: &str, key: &str) -> Result<(), AddError> {
        self.remove_peer_record(&format!("{ROOT}/{}", segment(generation)?), key)
    }

    /// A 404 for an ID the service does not know means a repeat; one without
    /// that reason, as from a service without the route, stays a refusal.
    fn remove_peer_record(&self, path: &str, key: &str) -> Result<(), AddError> {
        let response = self.send_peer_without_body("DELETE", path, key)?;
        let refusal: Value = serde_json::from_slice(&response.body).unwrap_or_default();
        if response.status == 404 && refusal["detail"]["reason"] == "unknown" {
            return Ok(());
        }
        added(&response)
    }

    /// Request local revocation of this generation.
    pub fn disconnect_peer(&self, generation: &str, key: &str) -> Result<Peer, AddError> {
        self.change_peer(
            "POST",
            format!("{ROOT}/{}/disconnect", segment(generation)?),
            json!({}),
            key,
        )
    }
}

/// Follow invalidations. The cursor belongs to this one profile connection.
/// Read the snapshot on hello, and read it again for changes during the read.
impl Connection {
    /// Follow invalidations and resume from the last cursor on reconnect,
    /// waking directly on `cancel` without idle polling.
    pub fn watch_peers_with_cancel(
        &self,
        cursor: &mut Option<String>,
        cancel: &crate::StreamCancel,
        changed: &mut dyn FnMut(),
    ) -> Result<(), Error> {
        let mut frame = PeerFrame::default();
        let resume = cursor.clone();
        crate::transport::local::stream_with_cancel(
            self.socket.to_str().ok_or(Error::Invalid)?,
            "/api/stream?kinds=peer.connections.changed,resync",
            Some(&self.identity.profile_id),
            resume.as_deref(),
            std::time::Duration::from_secs(45),
            cancel,
            &mut |chunk| frame.push(chunk, cursor, changed),
        )
        .map_err(super::stream::stream_error)
    }
}

#[derive(Default)]
struct PeerFrame {
    line: Vec<u8>,
    kind: Vec<u8>,
    id: Option<String>,
    data: Vec<u8>,
}

impl PeerFrame {
    fn push(
        &mut self,
        chunk: &[u8],
        cursor: &mut Option<String>,
        changed: &mut dyn FnMut(),
    ) -> bool {
        for &byte in chunk {
            if byte != b'\n' {
                if self.line.len() >= 64 * 1024 {
                    return false;
                }
                self.line.push(byte);
                continue;
            }
            let line = self.line.trim_ascii_end();
            if line.is_empty() {
                match self.kind.as_slice() {
                    b"hello" => {
                        #[derive(Deserialize)]
                        struct Hello {
                            cursor: String,
                        }
                        let Ok(hello) = serde_json::from_slice::<Hello>(&self.data) else {
                            return false;
                        };
                        if cursor.is_none() {
                            *cursor = Some(hello.cursor);
                        }
                        changed();
                    }
                    b"resync" | b"peer.connections.changed" => {
                        *cursor = self.id.take();
                        changed();
                    }
                    _ => {}
                }
                self.kind.clear();
                self.data.clear();
                self.id = None;
            } else if let Some(value) = line.strip_prefix(b"event:") {
                self.kind = value.trim_ascii().to_vec();
            } else if let Some(value) = line.strip_prefix(b"id:") {
                let Ok(value) = std::str::from_utf8(value.trim_ascii()) else {
                    return false;
                };
                self.id = Some(value.into());
            } else if let Some(value) = line.strip_prefix(b"data:") {
                self.data = value.trim_ascii_start().to_vec();
            }
            self.line.clear();
        }
        true
    }
}
