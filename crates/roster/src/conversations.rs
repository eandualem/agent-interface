//! One conversation per artifact, read and written through Backbone's
//! authenticated local API.
//!
//! A conversation lasts across all of an artifact's versions. Its entries are
//! owner and agent messages, and the events the artifact produces when a new
//! version appears. Transport and parsing run on I/O workers, never the UI
//! thread.

use serde::{Deserialize, Serialize};

use crate::profiles::{Connection, Identity};

/// What a conversation is about.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A document, across its revisions.
    Document,
    /// A workbook, across its revisions.
    Sheet,
    /// An answer and its corrections.
    Response,
    /// A shared skill.
    Skill,
    /// A policy.
    Policy,
    /// One immutable recorded interaction.
    Interaction,
}

/// One entry, in the order Backbone stored it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Entry {
    /// Stable and increasing across the installation.
    pub id: u64,
    #[serde(flatten)]
    /// What it says.
    pub body: Body,
    /// When Backbone stored it, RFC 3339 UTC.
    pub created_at: String,
    /// Who wrote it; for events, who published.
    pub author: Author,
    /// The version or place the author was looking at.
    #[serde(default)]
    pub anchor: Option<Anchor>,
}

/// What an entry says.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Body {
    /// Something the owner or an agent wrote.
    Message {
        /// The text; Agent Backbone sets its length limit.
        text: String,
        /// Owner messages: the agent it was addressed to.
        #[serde(default)]
        recipient: Option<Agent>,
        /// Agent messages: the entry this answers.
        #[serde(default)]
        in_reply_to: Option<u64>,
        /// Agent messages: the version this reply produced.
        #[serde(default)]
        resulting_revision_id: Option<String>,
        /// Owner messages: how far delivery got.
        #[serde(default)]
        delivery: Option<Delivery>,
        /// Owner messages: the images it carries, in order.
        #[serde(default)]
        attachments: Vec<Attachment>,
    },
    /// A new version of the artifact appeared.
    Revision {
        /// The version.
        revision: Revision,
    },
}

/// An image a message carries, read back with [`Client::image`].
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Attachment {
    /// Its identity within the conversation.
    pub attachment_id: String,
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
    pub media_type: String,
    /// Its size.
    pub bytes: u64,
}

/// The types of image a message may carry.
pub const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// The largest image Backbone keeps: 10 MiB.
pub const IMAGE_LIMIT: usize = 10 * 1024 * 1024;

/// The most images one message carries.
pub const IMAGES_PER_MESSAGE: usize = 4;

/// How long an image may take to go up or come back. A joined machine gives
/// a transfer 90 seconds, enough for the largest image on a slow link.
const IMAGE_WAIT: std::time::Duration = std::time::Duration::from_secs(90);

/// Who wrote an entry.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Author {
    /// The person using the app.
    Owner,
    /// An agent, by registration.
    Agent {
        /// Stable registration identity.
        agent_id: String,
        /// Current registered name.
        name: String,
    },
    /// Backbone itself, such as for a change it observed, or an author type
    /// this client does not know.
    #[serde(other)]
    System,
}

/// An agent registration: stable identity plus its current name.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Agent {
    /// Stable registration identity.
    pub agent_id: String,
    /// Current registered name.
    pub name: String,
}

/// How far an owner message's delivery got. A reply is a later entry, not a
/// delivery state.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Stored, queued or retrying.
    Pending,
    /// Pasted, or acknowledged from the inbox.
    Delivered,
    /// Waiting in the recipient's inbox.
    Held,
    /// Refused or expired; it can be redelivered.
    Failed,
    /// A state this client does not know. The message shows as stored: it is
    /// neither followed nor offered for redelivery.
    #[serde(other)]
    Unknown,
}

/// Where an entry points: a version, and a range within it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Anchor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// The version the author was viewing.
    pub revision_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Sheets: the selected cells.
    pub sheet: Option<SheetAnchor>,
    /// The text shown when it was written, such as `Runs!B3:D5`; display only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Cells by stable tab, row and column identity, so a sort or move keeps them.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct SheetAnchor {
    /// Stable tab identity.
    pub tab_id: String,
    /// Rows, in selection order.
    pub row_ids: Vec<String>,
    /// Columns, in selection order.
    pub column_ids: Vec<String>,
}

/// A version that appeared.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Revision {
    /// The new version's identity.
    pub revision_id: String,
    /// Such as `rev 12`.
    pub label: String,
    /// Sheets: the cells that changed, when the provider could compute them.
    #[serde(default)]
    pub changed: Vec<Changed>,
}

/// Changed cells, by label and stable identity.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Changed {
    /// Display text.
    pub label: String,
    /// The cells, by stable identity.
    pub sheet: SheetAnchor,
}

/// The most a response may hold; the provider caps a page at 1 MiB.
const LIMIT: usize = 1024 * 1024 + 64 * 1024;

impl Kind {
    /// The path segment the API uses.
    pub fn name(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Sheet => "sheet",
            Self::Response => "response",
            Self::Skill => "skill",
            Self::Policy => "policy",
            Self::Interaction => "interaction",
        }
    }
}

/// An agent as a conversation lists it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Participant {
    /// Stable registration identity; empty while unassigned.
    #[serde(default, deserialize_with = "text")]
    pub agent_id: String,
    /// Current registered name; empty while unassigned.
    #[serde(default, deserialize_with = "text")]
    pub name: String,
    /// `active`, `retired` or `unassigned`.
    #[serde(default)]
    pub status: String,
    /// Whether it receives messages that name no recipient.
    #[serde(default)]
    pub responsible: bool,
}

/// A string the provider may send as null.
fn text<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

/// One page of a conversation and its header.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Conversation {
    /// What it is about.
    pub kind: Kind,
    /// The artifact's stable identity.
    pub artifact_id: String,
    /// The default recipient.
    pub responsible: Participant,
    /// The responsible agent and every agent addressed or writing here.
    #[serde(default)]
    pub participants: Vec<Participant>,
    /// Messages, events excluded.
    pub total: u64,
    /// Agent messages and events after `read_through`.
    pub unread: u64,
    /// The owner's read marker; the "new" divider sits after it.
    #[serde(default)]
    pub read_through: Option<u64>,
    /// Oldest to newest within the page.
    pub entries: Vec<Entry>,
    /// Pass as [`Page::Before`]; `None` at the start.
    pub older: Option<String>,
}

/// Header counts after the read marker moved.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub struct Counts {
    /// The marker now.
    pub read_through: u64,
    /// Agent messages and events after it.
    pub unread: u64,
    /// Messages, events excluded.
    pub total: u64,
}

/// Which page of a conversation to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    /// The newest entries.
    Newest,
    /// Entries older than a page's `older` cursor.
    Before(String),
    /// Exactly these entries, up to 50, to follow their delivery.
    Entries(Vec<u64>),
}

/// An owner message to append.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Message {
    /// Client request ID, sent as `X-Backbone-Request-ID`; a retry reuses it.
    #[serde(skip)]
    pub request_id: String,
    /// The text; Agent Backbone sets its length limit.
    pub text: String,
    /// Registration ID or name; `None` for the responsible agent.
    pub recipient: Option<String>,
    /// What the owner was looking at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
    /// Images uploaded with [`Client::upload`], by ID, at most
    /// [`IMAGES_PER_MESSAGE`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
}

/// What became of an image's upload.
#[derive(Clone, Debug, PartialEq)]
pub enum Upload {
    /// Kept under this ID, for a message to name.
    Kept(String),
    /// Refused, with text safe to show the person.
    Refused(String),
    /// No answer that says either way. An image kept without its answer is
    /// one no message names, which Backbone removes after a day.
    Unknown,
}

/// What became of a send or a redelivery.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Stored; the entry carries its delivery state.
    Accepted(Box<Entry>),
    /// A redelivery for this entry is already queued.
    AlreadyPending,
    /// Refused with a typed code and readable text.
    Refused {
        /// Such as `too_long` or `rate_limited`.
        error: String,
        /// Safe to show the person.
        message: String,
    },
    /// No answer that says either way; retry with the same request ID.
    Unknown,
    /// The request ID was already used for another request. Nothing changed,
    /// and only a new request ID can send this one.
    Conflict,
}

/// Why a conversation could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Backbone could not provide the conversation: it answered with an unexpected status.
    Unavailable,
    /// Backbone answered but did not let this app read or write it.
    Forbidden,
    /// Backbone knows no such artifact.
    UnknownArtifact,
    /// The response violated the bounded contract.
    Unreadable,
    /// A verified profile connection failed or rejected its captured binding.
    Connection(crate::profiles::Error),
}

impl Error {
    /// Safe, fixed text for the person.
    pub fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "Agent Backbone could not provide this conversation.",
            Self::Forbidden => "Agent Backbone did not let this app open this conversation.",
            Self::UnknownArtifact => "Agent Backbone has no record of this item.",
            Self::Unreadable => "Agent Backbone returned an unreadable conversation.",
            Self::Connection(
                crate::profiles::Error::BindingRequired | crate::profiles::Error::BindingMismatch,
            ) => {
                "The Agent Backbone profile binding was refused. Reconnect to the original profile."
            }
            Self::Connection(_) => "The original Agent Backbone profile is unavailable.",
        }
    }
}

/// One artifact's conversation on an immutable verified profile connection.
/// Clone this client for pending operations; retries keep its original
/// connection. No method re-resolves configuration or changes origin.
#[derive(Clone)]
pub struct Client {
    connection: Connection,
    kind: Kind,
    id: String,
}

impl Client {
    /// Bind an artifact from `origin` to its verified connection before any I/O.
    pub fn new(
        connection: Connection,
        origin: &Identity,
        kind: Kind,
        id: String,
    ) -> Result<Self, Error> {
        if connection.identity() != origin {
            return Err(Error::Connection(crate::profiles::Error::BindingMismatch));
        }
        if !token(&id) {
            return Err(Error::Unreadable);
        }
        Ok(Self {
            connection,
            kind,
            id,
        })
    }

    /// Full identity for labelling pending operations and validating callbacks.
    pub fn identity(&self) -> &Identity {
        self.connection.identity()
    }

    /// The conversation this client posts to: clients with equal threads
    /// post to the same one.
    pub fn thread(&self) -> (Identity, Kind, String) {
        (self.identity().clone(), self.kind, self.id.clone())
    }

    /// Read a page on this artifact's original connection, on an I/O worker.
    pub fn show(&self, page: &Page) -> Result<Conversation, Error> {
        show_using(&self.connection, self.kind, &self.id, page)
    }

    /// Send on the original connection. Retry an uncertain result with the same
    /// message, including its original request ID, recipient and anchor.
    pub fn send(&self, message: &Message) -> Outcome {
        send_using(&self.connection, self.kind, &self.id, message)
    }

    /// Retry delivery of the original entry; preserve the request ID on retry.
    pub fn redeliver(&self, entry: u64, request_id: &str) -> Outcome {
        redeliver_using(&self.connection, self.kind, &self.id, entry, request_id)
    }

    /// Upload an image of type `media_type` for a message to name, on an I/O
    /// worker.
    pub fn upload(&self, media_type: &str, bytes: Vec<u8>) -> Upload {
        let Some(path) = base(self.kind, &self.id).map(|base| base + "/attachments") else {
            return Upload::Unknown;
        };
        if !IMAGE_TYPES.contains(&media_type) {
            return Upload::Refused("Only PNG, JPEG, GIF and WebP images can be sent.".into());
        }
        if bytes.len() > IMAGE_LIMIT {
            return Upload::Refused("An image can be at most 10 MB.".into());
        }
        let response = self
            .connection
            .upload(&path, bytes, media_type, LIMIT, IMAGE_WAIT);
        uploaded(response.map_err(Error::Connection))
    }

    /// The bytes of image `attachment_id`, on an I/O worker.
    pub fn image(&self, attachment_id: &str) -> Result<Vec<u8>, Error> {
        let path = base(self.kind, &self.id)
            .filter(|_| token(attachment_id))
            .ok_or(Error::Unreadable)?
            + "/attachments/"
            + attachment_id;
        let response = self
            .connection
            .response_within(&path, None, IMAGE_LIMIT, IMAGE_WAIT)
            .map_err(Error::Connection)?;
        match response.status {
            200 => Ok(response.body),
            404 => Err(missing(&response.body)),
            401 | 403 => Err(Error::Forbidden),
            _ => Err(Error::Unavailable),
        }
    }

    /// Advance this artifact's read marker without changing its origin.
    pub fn read(&self, through: u64) -> Result<Counts, Error> {
        read_using(&self.connection, self.kind, &self.id, through)
    }
}

/// Read one page of a conversation. Runs on an I/O worker.
fn show_using(
    connection: &Connection,
    kind: Kind,
    id: &str,
    page: &Page,
) -> Result<Conversation, Error> {
    let path = show_path(kind, id, page).ok_or(Error::Unreadable)?;
    let response = exchange(connection, &path, None)?;
    match response.status {
        200 => parse(&response.body),
        404 => Err(missing(&response.body)),
        401 | 403 => Err(Error::Forbidden),
        _ => Err(Error::Unavailable),
    }
}

/// Append an owner message. Runs on an I/O worker.
fn send_using(connection: &Connection, kind: Kind, id: &str, message: &Message) -> Outcome {
    let Some(path) = base(kind, id).map(|base| base + "/messages") else {
        return Outcome::Unknown;
    };
    let Ok(body) = serde_json::to_vec(message) else {
        return Outcome::Unknown;
    };
    outcome(post(connection, &path, body, &message.request_id))
}

/// Queue a new delivery for a failed owner message. Runs on an I/O worker.
fn redeliver_using(
    connection: &Connection,
    kind: Kind,
    id: &str,
    entry: u64,
    request_id: &str,
) -> Outcome {
    let Some(path) = base(kind, id).map(|base| format!("{base}/messages/{entry}/redeliver")) else {
        return Outcome::Unknown;
    };
    outcome(post(connection, &path, b"{}".to_vec(), request_id))
}

/// Move the owner's read marker forward. Runs on an I/O worker.
fn read_using(
    connection: &Connection,
    kind: Kind,
    id: &str,
    through: u64,
) -> Result<Counts, Error> {
    let path = base(kind, id).ok_or(Error::Unreadable)? + "/read";
    let body = serde_json::json!({ "read_through": through })
        .to_string()
        .into_bytes();
    let response = exchange(connection, &path, Some(body))?;
    match response.status {
        200 => parse(&response.body),
        404 => Err(missing(&response.body)),
        401 | 403 => Err(Error::Forbidden),
        _ => Err(Error::Unavailable),
    }
}

fn show_path(kind: Kind, id: &str, page: &Page) -> Option<String> {
    let mut path = base(kind, id)? + "?limit=50";
    match page {
        Page::Newest => {}
        Page::Before(cursor) if !token(cursor) => return None,
        Page::Before(cursor) => path.push_str(&format!("&before={cursor}")),
        Page::Entries(ids) if ids.is_empty() || ids.len() > 50 => return None,
        Page::Entries(ids) => {
            let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
            path.push_str(&format!("&entries={}", ids.join(",")));
        }
    }
    Some(path)
}

fn base(kind: Kind, id: &str) -> Option<String> {
    token(id).then(|| format!("/api/conversations/{}/{id}", kind.name()))
}

/// Identifiers and cursors are opaque but never need escaping.
/// An ID fit to name in a path: never `.` or `..`, which a path resolves.
fn token(text: &str) -> bool {
    !text.is_empty()
        && text != "."
        && text != ".."
        && text.len() <= 128
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
}

fn exchange(
    connection: &Connection,
    path: &str,
    body: Option<Vec<u8>>,
) -> Result<crate::transport::local::Response, Error> {
    connection
        .response(path, body, LIMIT)
        .map_err(Error::Connection)
}

fn post(
    connection: &Connection,
    path: &str,
    body: Vec<u8>,
    request_id: &str,
) -> Result<crate::transport::local::Response, Error> {
    connection
        .post(path, body, request_id, LIMIT)
        .map_err(Error::Connection)
}

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    if body.len() > LIMIT {
        return Err(Error::Unreadable);
    }
    serde_json::from_slice(body).map_err(|_| Error::Unreadable)
}

/// The service's `not_found` is an artifact it has no record of; any other
/// 404 is an answer this app can't use.
fn missing(body: &[u8]) -> Error {
    let refusal: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    if refusal["detail"]["code"] == "not_found" {
        Error::UnknownArtifact
    } else {
        Error::Unavailable
    }
}

/// Read an upload's answer: 201 with the ID, or a refusal in the
/// conversation's body (415) or the error envelope (413 and others).
fn uploaded(response: Result<crate::transport::local::Response, Error>) -> Upload {
    #[derive(Deserialize)]
    struct Kept {
        attachment_id: String,
    }
    let response = match response {
        Ok(response) => response,
        Err(
            error @ Error::Connection(
                crate::profiles::Error::BindingRequired | crate::profiles::Error::BindingMismatch,
            ),
        ) => return Upload::Refused(error.message().into()),
        Err(_) => return Upload::Unknown,
    };
    if response.status == 201 {
        return match parse::<Kept>(&response.body) {
            Ok(kept) if token(&kept.attachment_id) => Upload::Kept(kept.attachment_id),
            _ => Upload::Unknown,
        };
    }
    let refusal: serde_json::Value = serde_json::from_slice(&response.body).unwrap_or_default();
    let code = refusal["error"]
        .as_str()
        .or_else(|| refusal["detail"]["code"].as_str());
    match (response.status, code) {
        // This app sends no image over 10 MB, the most Backbone takes, so a
        // smaller limit or a body refused as not text is an Agent Backbone
        // from before images.
        (413, _) | (422, Some("invalid_request")) => Upload::Refused(
            "This Agent Backbone cannot take images. Update it to send them.".into(),
        ),
        (_, Some("too_large")) => Upload::Refused("An image can be at most 10 MB.".into()),
        (415, _) | (_, Some("unsupported_type")) => {
            Upload::Refused("Only whole PNG, JPEG, GIF and WebP images can be sent.".into())
        }
        (401 | 403, _) => {
            Upload::Refused("Agent Backbone did not let this app send images.".into())
        }
        // An Agent Backbone without images has no such route.
        (404 | 405, _) if refusal["detail"]["code"] != "not_found" => Upload::Refused(
            "This Agent Backbone cannot take images. Update it to send them.".into(),
        ),
        (404, _) => Upload::Refused("Agent Backbone has no record of this item.".into()),
        _ => Upload::Unknown,
    }
}

fn outcome(response: Result<crate::transport::local::Response, Error>) -> Outcome {
    #[derive(Deserialize)]
    struct Reply {
        result: String,
        #[serde(default)]
        entry: Option<Entry>,
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        message: Option<String>,
    }
    let response = match response {
        Ok(response) => response,
        Err(
            error @ Error::Connection(
                crate::profiles::Error::BindingRequired | crate::profiles::Error::BindingMismatch,
            ),
        ) => {
            return Outcome::Refused {
                error: "binding_refused".into(),
                message: error.message().into(),
            };
        }
        Err(_) => return Outcome::Unknown,
    };
    if response.status == 409
        && serde_json::from_slice::<serde_json::Value>(&response.body)
            .is_ok_and(|refusal| refusal["detail"]["code"] == "request_conflict")
    {
        return Outcome::Conflict;
    }
    let Ok(reply) = parse::<Reply>(&response.body) else {
        return Outcome::Unknown;
    };
    match (reply.result.as_str(), reply.entry) {
        ("accepted" | "queued", Some(entry)) if (200..300).contains(&response.status) => {
            Outcome::Accepted(Box::new(entry))
        }
        ("already_pending", _) => Outcome::AlreadyPending,
        ("refused", _) if (400..500).contains(&response.status) || response.status == 200 => {
            Outcome::Refused {
                error: reply.error.unwrap_or_default(),
                message: reply
                    .message
                    .unwrap_or_else(|| "Agent Backbone refused the message.".to_owned()),
            }
        }
        _ => Outcome::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bodies captured from the provider's routes.
    #[test]
    fn provider_bodies_parse() {
        let page: Conversation = parse(br#"{"kind": "document", "artifact_id": "59dc30d330934c35ba501c6622e1bcfd", "title": "Benchmark runs", "latest_revision_id": "2", "responsible": {"agent_id": "b0c85a4ec22d4754a1183fd1abf8ef1f", "name": "builder", "status": "active"}, "participants": [{"agent_id": "b0c85a4ec22d4754a1183fd1abf8ef1f", "name": "builder", "status": "active", "responsible": true}], "total": 2, "unread": 2, "read_through": 0, "entries": [{"id": 1, "kind": "message", "created_at": "2026-10-27T18:16:51.345939Z", "author": {"type": "owner", "agent_id": null, "name": "owner"}, "text": "Could History come before column paging?", "anchor": {"revision_id": "1", "label": "Runs!B3:D5"}, "recipient": {"agent_id": "b0c85a4ec22d4754a1183fd1abf8ef1f", "name": "builder"}, "delivery": "pending"}, {"id": 2, "kind": "revision", "created_at": "2026-10-27T18:16:51.352948Z", "author": {"type": "agent", "agent_id": "b0c85a4ec22d4754a1183fd1abf8ef1f", "name": "builder"}, "revision": {"revision_id": "2", "label": "rev 2"}}, {"id": 3, "kind": "message", "created_at": "2026-10-27T18:16:51.356040Z", "author": {"type": "agent", "agent_id": "b0c85a4ec22d4754a1183fd1abf8ef1f", "name": "builder"}, "text": "Done, see rev 2.", "anchor": null, "in_reply_to": 1, "resulting_revision_id": "2"}], "older": null, "newer": null}"#).unwrap();
        assert!(matches!(page.entries[0].author, Author::Owner));
        let unassigned: Participant =
            serde_json::from_str(r#"{"agent_id":null,"name":null,"status":"unassigned"}"#).unwrap();
        assert!(unassigned.name.is_empty());
        let observed: Author =
            serde_json::from_str(r#"{"type":"backbone","agent_id":null,"name":"backbone"}"#)
                .unwrap();
        assert_eq!(observed, Author::System);
        assert!(
            matches!(&page.entries[1].body, Body::Revision { revision } if revision.changed.is_empty())
        );
        assert!(matches!(&page.entries[2].body,
            Body::Message { resulting_revision_id: Some(id), in_reply_to: Some(1), .. } if id == "2"));
        let reply = |status, body: &str| {
            outcome(Ok(crate::transport::local::Response {
                status,
                body: body.as_bytes().to_vec(),
                sheet_warnings: None,
            }))
        };
        assert_eq!(
            reply(
                200,
                r#"{"result": "already_pending", "entry": {"id": 1, "kind": "message", "created_at": "2026-10-27T18:16:51.345939Z", "author": {"type": "owner", "agent_id": null, "name": "owner"}, "text": "Could History come before column paging?", "anchor": {"revision_id": "1", "label": "Runs!B3:D5"}, "recipient": {"agent_id": "b0c85a4ec22d4754a1183fd1abf8ef1f", "name": "builder"}, "delivery": "pending"}, "error": null}"#
            ),
            Outcome::AlreadyPending
        );
    }

    fn serve_requests(
        listener: std::os::unix::net::UnixListener,
        replies: Vec<(u16, String)>,
    ) -> std::thread::JoinHandle<Vec<(String, String, Vec<u8>)>> {
        use std::io::{Read, Write};
        use std::time::Duration;
        listener.set_nonblocking(false).unwrap();
        std::thread::spawn(move || {
            let mut recorded = Vec::with_capacity(replies.len());
            for (status, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut raw = Vec::new();
                while !raw.ends_with(b"\r\n\r\n") {
                    let mut byte = [0u8; 1];
                    stream.read_exact(&mut byte).unwrap();
                    raw.push(byte[0]);
                    assert!(raw.len() < 16384);
                }
                let headers = String::from_utf8(raw).unwrap();
                let request_line = headers.lines().next().unwrap_or_default().to_owned();
                let len = headers
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                let mut req_body = vec![0u8; len];
                if len > 0 {
                    stream.read_exact(&mut req_body).unwrap();
                }
                write!(
                    stream,
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                recorded.push((request_line, headers, req_body));
            }
            recorded
        })
    }

    fn assert_no_io(listener: &std::os::unix::net::UnixListener) {
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn client_rejects_mismatched_origin_before_io() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let other = Identity {
            profile_id: "other-profile".into(),
            ..connection.identity().clone()
        };
        let err = Client::new(connection, &other, Kind::Document, "doc-1".into())
            .err()
            .unwrap();
        assert_eq!(
            err,
            Error::Connection(crate::profiles::Error::BindingMismatch)
        );
        assert_no_io(&listener);
    }

    #[test]
    fn client_rejects_path_traversal_artifact_id_before_io() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let origin = connection.identity().clone();
        for bad in ["..", ".", "../secret", ""] {
            let err = Client::new(connection.clone(), &origin, Kind::Document, bad.into())
                .err()
                .unwrap();
            assert_eq!(err, Error::Unreadable);
        }
        assert_no_io(&listener);
    }

    #[test]
    fn upload_refuses_unsupported_media_type_before_io() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, Kind::Document, "doc-1".into()).unwrap();
        assert!(matches!(
            client.upload("application/pdf", b"%PDF".to_vec()),
            Upload::Refused(msg) if msg.contains("PNG, JPEG, GIF and WebP")
        ));
        assert_no_io(&listener);
    }

    #[test]
    fn upload_refuses_oversized_image_before_io() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, Kind::Document, "doc-1".into()).unwrap();
        assert!(matches!(
            client.upload("image/png", vec![0u8; IMAGE_LIMIT + 1]),
            Upload::Refused(msg) if msg.contains("10 MB")
        ));
        assert_no_io(&listener);
    }

    #[test]
    fn upload_returns_kept_id_on_created_response() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let server = serve_requests(
            listener,
            vec![(201, r#"{"attachment_id":"att-42"}"#.into())],
        );
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, Kind::Document, "doc-1".into()).unwrap();
        let uploaded = client.upload("image/png", b"\x89PNG".to_vec());
        let requests = server.join().unwrap();
        assert_eq!(uploaded, Upload::Kept("att-42".into()));
        assert_eq!(
            requests[0].0,
            "POST /api/conversations/document/doc-1/attachments HTTP/1.1"
        );
        assert_eq!(requests[0].2, b"\x89PNG");
    }

    #[test]
    fn upload_maps_413_legacy_rejection_to_update_refusal() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let server = serve_requests(listener, vec![(413, "{}".into())]);
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, Kind::Document, "doc-1".into()).unwrap();
        let result = client.upload("image/png", b"\x89PNG".to_vec());
        server.join().unwrap();
        assert!(matches!(result, Upload::Refused(msg) if msg.contains("Update it")));
    }

    #[test]
    fn upload_maps_415_to_media_type_refusal() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let server = serve_requests(listener, vec![(415, "{}".into())]);
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, Kind::Document, "doc-1".into()).unwrap();
        let result = client.upload("image/png", b"\x89PNG".to_vec());
        server.join().unwrap();
        assert!(matches!(result, Upload::Refused(msg) if msg.contains("PNG, JPEG, GIF and WebP")));
    }

    #[test]
    fn read_marker_advances_read_through_counts() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let server = serve_requests(
            listener,
            vec![(200, r#"{"read_through":12,"unread":0,"total":12}"#.into())],
        );
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, Kind::Document, "doc-1".into()).unwrap();
        let counts = client.read(12).unwrap();
        let requests = server.join().unwrap();
        assert_eq!(
            counts,
            Counts {
                read_through: 12,
                unread: 0,
                total: 12
            }
        );
        assert_eq!(
            requests[0].0,
            "POST /api/conversations/document/doc-1/read HTTP/1.1"
        );
        let body: serde_json::Value = serde_json::from_slice(&requests[0].2).unwrap();
        assert_eq!(body["read_through"], 12);
    }

    #[test]
    fn show_distinguishes_not_found_detail_from_bare_404() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let server = serve_requests(
            listener,
            vec![
                (404, r#"{"detail":{"code":"not_found"}}"#.into()),
                (404, "{}".into()),
            ],
        );
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, Kind::Document, "doc-1".into()).unwrap();
        assert_eq!(client.show(&Page::Newest), Err(Error::UnknownArtifact));
        assert_eq!(client.show(&Page::Newest), Err(Error::Unavailable));
        server.join().unwrap();
    }

    #[test]
    fn send_maps_request_conflict_409_to_conflict_outcome() {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let server = serve_requests(
            listener,
            vec![(409, r#"{"detail":{"code":"request_conflict"}}"#.into())],
        );
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, Kind::Document, "doc-1".into()).unwrap();
        let outcome = client.send(&Message {
            request_id: "req-99".into(),
            text: "Hello".into(),
            recipient: None,
            anchor: None,
            attachments: Vec::new(),
        });
        let requests = server.join().unwrap();
        assert_eq!(outcome, Outcome::Conflict);
        assert!(
            requests[0]
                .1
                .to_ascii_lowercase()
                .contains("x-backbone-request-id: req-99\r\n")
        );
    }
}
