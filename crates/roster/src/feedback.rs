//! Explicit user feedback on an authored record, through Core's message API.

use serde::Deserialize;

use crate::{
    profiles::{Connection, Error, Identity},
    valid_agent,
    views::{ReportContent, ReportItem},
};

/// Result of one user-initiated submission. No outcome causes an automatic retry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The server accepted the message; its detail distinguishes delivery and holds.
    Accepted(String),
    /// No message was accepted; the user may correct the problem and send again.
    Refused(String),
    /// Delivery may have happened. Check with the author before sending again.
    Unknown(String),
}

/// Result of sending a message pinned to a specific agent registration.
/// No outcome causes an automatic retry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistrationTell {
    /// Core accepted (delivered or queued) the message; shown as asked, never done.
    Asked(String),
    /// Core refused with 409 `registration_changed`: nothing was delivered.
    RegistrationChanged(String),
    /// Core refused the request: nothing was delivered.
    Refused(String),
    /// Delivery could not be confirmed: the message may have arrived.
    Unknown(String),
}

/// Reference included with the user's text. Never includes the authored HTML or prose.
pub fn reference(item: &ReportItem) -> String {
    let (label, path) = match &item.content {
        ReportContent::Response { .. } => ("response", "responses"),
        ReportContent::Document(_) => ("document revision", "documents"),
    };
    format!(
        "Feedback on {label} #{} (source=/api/{path}/{}).",
        item.id, item.id
    )
}

#[derive(Deserialize)]
struct Author {
    id: u64,
    author_id: String,
    agent_name: Option<String>,
}

#[derive(Deserialize)]
struct DocumentRevisions<'a> {
    #[serde(borrow)]
    items: Vec<&'a serde_json::value::RawValue>,
}

#[derive(Deserialize)]
struct DocumentRevisionAuthor {
    revision_id: String,
    author_id: String,
    agent_name: Option<String>,
}

#[derive(Deserialize)]
struct Delivery {
    ok: bool,
    queued: bool,
    outcome: String,
    detail: String,
}

/// Feedback on one retained record, pinned to its originating profile.
/// Clones retain the same connection for delayed submissions.
#[derive(Clone)]
pub struct Client {
    connection: Connection,
    item: ReportItem,
}

impl Client {
    /// Reject a record from another profile or machine before any I/O.
    pub fn new(connection: Connection, origin: &Identity, item: ReportItem) -> Result<Self, Error> {
        if connection.identity() != origin {
            return Err(Error::BindingMismatch);
        }
        Ok(Self { connection, item })
    }

    /// Validate author and submit on the same captured binding. An unknown
    /// delivery must be checked before another send.
    pub fn send(&self, text: &str) -> Outcome {
        send_using(
            &self.connection,
            &self.item,
            text,
            None,
            None,
            false,
            |_, _| Ok(()),
        )
    }

    /// Validate author and submit with caller-supplied `request_id` (32
    /// lowercase hex digits) through the same author checks as [`Self::send`].
    /// When `expected_target` is set (retrying an uncertain send), refuses if
    /// the verified author's registered agent name changed. `uncertain` says that
    /// an earlier attempt with this ID may have arrived, which a refusal because
    /// the home moves doesn't settle. `before_post` runs
    /// after author verification and before `POST /api/messages`; returning
    /// `Err` aborts dispatch without sending.
    pub fn send_with_request_id(
        &self,
        text: &str,
        request_id: &str,
        expected_target: Option<&str>,
        uncertain: bool,
        before_post: impl FnOnce(&str, &str) -> Result<(), String>,
    ) -> Outcome {
        if request_id.len() != 32 || !crate::is_uuid(request_id) {
            return Outcome::Refused("Invalid feedback request ID.".into());
        }
        send_using(
            &self.connection,
            &self.item,
            text,
            Some(request_id),
            expected_target,
            uncertain,
            before_post,
        )
    }
}

fn fetch(
    connection: &Connection,
    path: &str,
    body: Option<Vec<u8>>,
    limit: usize,
    wait: std::time::Duration,
) -> Result<Vec<u8>, Error> {
    let response = connection.response_within(path, body, limit, wait)?;
    if (200..300).contains(&response.status) {
        Ok(response.body)
    } else {
        Err(Error::Refused(response.status))
    }
}

/// Revalidate the author, then send once. Runs on an I/O worker.
/// The existing 4 MiB and 15 s guards (inherited from the response path,
/// unmeasured) bound reply buffering and stalled I/O for both responses and
/// metadata-only document revisions (no HTML is downloaded).
fn send_using(
    connection: &Connection,
    item: &ReportItem,
    text: &str,
    request_id: Option<&str>,
    expected_target: Option<&str>,
    uncertain: bool,
    before_post: impl FnOnce(&str, &str) -> Result<(), String>,
) -> Outcome {
    const UNAVAILABLE: &str =
        "This record is no longer available. Your feedback has not been sent.";
    const UNVERIFIED: &str = "Could not verify the author. Your feedback has not been sent.";
    let refused = |text: &str| Outcome::Refused(text.into());
    if text.trim().is_empty() {
        return refused("Enter feedback before sending.");
    }
    let Some(author_id) = item.author_id.as_deref().filter(|id| crate::is_uuid(id)) else {
        return refused("This record has no stable author identity. Refresh it before sending.");
    };
    if item.id == 0 || item.id > i64::MAX as u64 {
        return refused("This record has an invalid reference.");
    }
    let path = match &item.content {
        ReportContent::Response { .. } => format!("/api/responses/{}", item.id),
        ReportContent::Document(metadata) => {
            if !crate::is_uuid(&metadata.document_id) {
                return refused("This record has an invalid reference.");
            }
            if item.id == i64::MAX as u64 {
                format!("/api/documents/{}/revisions?limit=1", metadata.document_id)
            } else {
                format!(
                    "/api/documents/{}/revisions?before={}&limit=1",
                    metadata.document_id,
                    item.id + 1
                )
            }
        }
    };
    let body = match fetch(
        connection,
        &path,
        None,
        4 * 1024 * 1024,
        std::time::Duration::from_secs(15),
    ) {
        Ok(body) => body,
        Err(Error::Refused(404)) => return refused(UNAVAILABLE),
        Err(error) if error.nothing_was_taken() => {
            return refused(home_away(error, uncertain).unwrap_or(
                "The Agent Interface Core profile binding was refused. Your feedback has not been sent.",
            ));
        }
        _ => return refused(UNVERIFIED),
    };
    let author = match &item.content {
        ReportContent::Response { .. } => {
            let Ok(author) = serde_json::from_slice::<Author>(&body) else {
                return refused(UNVERIFIED);
            };
            author
        }
        ReportContent::Document(_) => {
            if !crate::views::is_json_object(&body) {
                return refused(UNVERIFIED);
            }
            let Ok(page) = serde_json::from_slice::<DocumentRevisions<'_>>(&body) else {
                return refused(UNVERIFIED);
            };
            let mut items = page.items.into_iter();
            let Some(raw) = items.next() else {
                return refused(UNAVAILABLE);
            };
            if items.next().is_some() || !crate::views::is_json_object(raw.get().as_bytes()) {
                return refused(UNVERIFIED);
            }
            let Ok(entry) = serde_json::from_str::<DocumentRevisionAuthor>(raw.get()) else {
                return refused(UNVERIFIED);
            };
            if entry.revision_id != item.id.to_string() {
                return refused(UNAVAILABLE);
            }
            Author {
                id: item.id,
                author_id: entry.author_id,
                agent_name: entry.agent_name,
            }
        }
    };
    if author.id != item.id || author.author_id != author_id {
        return refused("The record's author changed. Reopen it before sending.");
    }
    let Some(target) = author.agent_name.filter(|name| valid_agent(name)) else {
        return refused("This author is no longer registered. Your feedback has not been sent.");
    };
    if expected_target.is_some_and(|expected| expected != target) {
        return refused(
            "The record's author name changed since your earlier attempt. Check with the author before sending again.",
        );
    }
    let message = format!("{}\n\n{text}", reference(item));
    if let Err(reason) = before_post(&target, &message) {
        return Outcome::Refused(reason);
    }
    deliver(
        connection, &target, &message, "feedback", request_id, uncertain,
    )
}

/// Send `text` to `agent` of `connection`'s profile, as this app: a note
/// the person dropped on the agent. Runs on an I/O worker.
pub fn tell(connection: &Connection, agent: &str, text: &str) -> Outcome {
    if text.trim().is_empty() {
        return Outcome::Refused("Write something in the note before sending it.".into());
    }
    if !valid_agent(agent) {
        return Outcome::Refused(format!("{agent} is not an agent's name."));
    }
    deliver(connection, agent, text, "note", None, false)
}

/// Send `text` to `agent` only while its durable registration is still
/// `expected_registration_id` (`POST /api/messages`). Never retries on its own.
/// Runs on an I/O worker.
pub fn tell_registration(
    connection: &Connection,
    agent: &str,
    expected_registration_id: &str,
    text: &str,
) -> RegistrationTell {
    if text.trim().is_empty() {
        return RegistrationTell::Refused("Enter a message before sending.".into());
    }
    if !valid_agent(agent) {
        return RegistrationTell::Refused(format!("{agent} is not an agent's name."));
    }
    if expected_registration_id.len() != 32 || !crate::is_uuid(expected_registration_id) {
        return RegistrationTell::Refused(
            "This agent has no valid registration ID to guard the message.".into(),
        );
    }
    let body = serde_json::to_vec(&serde_json::json!({
        "target_session": agent,
        "message": text,
        "priority": false,
        "expected_registration_id": expected_registration_id,
    }))
    .expect("message JSON");
    let unknown = || {
        RegistrationTell::Unknown(format!(
            "Could not confirm whether the request reached {agent}. It may have arrived; check with {agent} before asking again."
        ))
    };
    let response = match connection.response_within(
        "/api/messages",
        Some(body),
        65536,
        std::time::Duration::from_secs(15),
    ) {
        Ok(response) => response,
        Err(error) if error.nothing_was_taken() => {
            return RegistrationTell::Refused(
                error
                    .home_refusal()
                    .unwrap_or(
                        "The Agent Interface Core profile binding was refused. Nothing was delivered.",
                    )
                    .into(),
            );
        }
        Err(_) => return unknown(),
    };
    if (200..300).contains(&response.status) {
        let Ok(delivery) = serde_json::from_slice::<Delivery>(&response.body) else {
            return unknown();
        };
        let detail = sanitize_detail(&delivery.detail);
        // Queued after a failed first attempt: Core still delivers it.
        if delivery.outcome == "delivery_failed" && !delivery.queued {
            return RegistrationTell::Unknown(if detail.is_empty() {
                format!(
                    "Delivery needs checking. The request may have arrived; check with {agent} before asking again."
                )
            } else {
                format!(
                    "Delivery needs checking. The request may have arrived; check with {agent} before asking again. {detail}"
                )
            });
        }
        if (delivery.ok && delivery.outcome == "delivered") || delivery.queued {
            return RegistrationTell::Asked(detail);
        }
        return RegistrationTell::Unknown(if detail.is_empty() {
            format!(
                "Delivery could not be confirmed. The request may have arrived; check with {agent} before asking again."
            )
        } else {
            format!(
                "Delivery could not be confirmed. The request may have arrived; check with {agent} before asking again. {detail}"
            )
        });
    }
    #[derive(Deserialize)]
    struct ErrorDetail {
        #[serde(default)]
        code: Option<String>,
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        reason: Option<String>,
    }
    let detail = serde_json::from_slice::<crate::DetailBody<ErrorDetail>>(&response.body)
        .ok()
        .map(|envelope| envelope.detail);
    if detail
        .as_ref()
        .and_then(|d| d.code.as_deref())
        .is_some_and(|code| code == "outcome_unknown")
    {
        return unknown();
    }
    let detail_message = detail
        .as_ref()
        .and_then(|d| d.message.as_deref())
        .map(sanitize_detail)
        .filter(|msg| !msg.is_empty());
    match response.status {
        409 if detail.as_ref().is_some_and(|d| {
            d.reason.as_deref() == Some("registration_changed")
                || d.code.as_deref() == Some("registration_changed")
        }) =>
        {
            RegistrationTell::RegistrationChanged(format!(
                "{agent}'s registration changed before the message could be sent. Nothing was delivered. Refresh access before asking again."
            ))
        }
        401 | 403 => RegistrationTell::Refused(
            "Agent Interface Core refused access to message this agent. Nothing was delivered."
                .into(),
        ),
        404 | 409 | 413 | 422 => RegistrationTell::Refused(match detail_message {
            Some(msg) => format!("{msg} Nothing was delivered."),
            None => format!(
                "Agent Interface Core refused the request for {agent} (HTTP {}). Nothing was delivered.",
                response.status
            ),
        }),
        _ => unknown(),
    }
}

/// Strip control characters from a Core delivery/refusal message. Length is
/// already bounded by the 65,536-byte `/api/messages` transport reply limit.
fn sanitize_detail(raw: &str) -> String {
    raw.chars().filter(|ch| !ch.is_control()).collect()
}

/// What to say when the home moves or has moved: of a repeat, that the earlier try
/// isn't known.
fn home_away(error: Error, uncertain: bool) -> Option<&'static str> {
    if uncertain {
        error.home_repeated()
    } else {
        error.home_refusal()
    }
}

/// Post `message` to `target` once; `what` names it in a refusal.
fn deliver(
    connection: &Connection,
    target: &str,
    message: &str,
    what: &str,
    request_id: Option<&str>,
    uncertain: bool,
) -> Outcome {
    let refused = |text: String| Outcome::Refused(text);
    let body = serde_json::to_vec(&serde_json::json!({
        "target_session": target,
        "from_entity": "agent-interface-app",
        "message": message,
        "priority": false,
    }))
    .expect("message JSON");
    let unknown = || {
        Outcome::Unknown(format!(
            "Delivery could not be confirmed. Your text is kept here; check with {target} before sending it again."
        ))
    };
    let posted = match request_id {
        Some(id) => connection
            .post("/api/messages", body, id, 65536)
            .and_then(|r| {
                if (200..300).contains(&r.status) {
                    Ok(r.body)
                } else {
                    Err(Error::Refused(r.status))
                }
            }),
        None => fetch(
            connection,
            "/api/messages",
            Some(body),
            65536,
            std::time::Duration::from_secs(15),
        ),
    };
    let body = match posted {
        Ok(body) => body,
        Err(Error::Refused(401 | 403)) => {
            return refused(format!(
                "Agent Interface Core refused this app's access. Your {what} has not been sent."
            ));
        }
        Err(Error::Refused(404 | 413 | 422)) => {
            return refused(format!(
                "Agent Interface Core refused this {what}. Your text is kept here."
            ));
        }
        Err(error) if error.nothing_was_taken() => {
            return refused(home_away(error, uncertain).map_or_else(
                || format!(
                    "The Agent Interface Core profile binding was refused. Your {what} has not been sent."
                ),
                str::to_owned,
            ));
        }
        Err(_) => return unknown(),
    };
    let Ok(delivery) = serde_json::from_slice::<Delivery>(&body) else {
        return unknown();
    };
    let detail: String = delivery
        .detail
        .chars()
        .filter(|ch| !ch.is_control())
        .take(2000)
        .collect();
    // Queued after a failed first attempt: Core still delivers it.
    if delivery.outcome == "delivery_failed" && !delivery.queued {
        Outcome::Unknown(format!("Delivery needs checking. {detail}"))
    } else if (delivery.ok && delivery.outcome == "delivered") || delivery.queued {
        Outcome::Accepted(detail)
    } else {
        Outcome::Unknown(format!("Delivery could not be confirmed. {detail}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::Identity;
    use crate::transport::tests::served_connection;
    use crate::views::DocumentMetadata;
    use crate::views::tests::serve_requests;
    use std::os::unix::net::UnixListener;

    const AUTHOR_UUID: &str = "0190c3a2-c110-7a3b-8c9d-0e1f2a3b4c5d";
    const OTHER_UUID: &str = "0190c3a2-c110-7a3b-8c9d-0e1f2a3b4c5e";
    const DOCUMENT_UUID: &str = "0190c3a2-c110-7a3b-8c9d-0e1f2a3b4c5f";

    fn response_item(id: u64, author_id: Option<&str>) -> ReportItem {
        ReportItem {
            id,
            author: "worker".into(),
            author_id: author_id.map(str::to_owned),
            registered: true,
            created_at: "2026-10-27T00:00:00Z".into(),
            conversation_id: Some("conv-1".into()),
            content: ReportContent::Response {
                question: "Did the build pass?".into(),
                answer: "SECRET_PROSE_NEVER_INCLUDED".into(),
                action: String::new(),
                superseded_by: None,
                blocks: Vec::new(),
                part_of: None,
                began: None,
            },
        }
    }

    fn document_item(id: u64) -> ReportItem {
        ReportItem {
            id,
            author: "writer".into(),
            author_id: Some(AUTHOR_UUID.into()),
            registered: true,
            created_at: "2026-10-27T00:00:00Z".into(),
            conversation_id: None,
            content: ReportContent::Document(DocumentMetadata {
                id,
                document_id: DOCUMENT_UUID.into(),
                author_id: AUTHOR_UUID.into(),
                author_name: "writer".into(),
                agent_name: Some("writer".into()),
                title: "Architecture notes".into(),
                created_at: "2026-10-27T00:00:00Z".into(),
                content_bytes: 128,
                content_sha256: "0".repeat(64),
                supersedes_id: None,
                superseded_by: None,
                summary: None,
                origin: None,
            }),
        }
    }

    fn assert_no_io(listener: &UnixListener) {
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    fn valid_author_body(id: u64, agent: Option<&str>) -> String {
        serde_json::json!({
            "id": id,
            "author_id": AUTHOR_UUID,
            "agent_name": agent,
        })
        .to_string()
    }

    #[test]
    fn client_rejects_mismatched_origin_before_io() {
        let (_dir, connection, listener) = served_connection();
        let other = Identity {
            profile_id: "different-profile".into(),
            ..connection.identity().clone()
        };
        let err = Client::new(connection, &other, response_item(1, Some(AUTHOR_UUID)))
            .err()
            .unwrap();
        assert_eq!(err, Error::BindingMismatch);
        assert_no_io(&listener);
    }

    #[test]
    fn blank_feedback_is_refused_before_io() {
        let (_dir, connection, listener) = served_connection();
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, response_item(1, Some(AUTHOR_UUID))).unwrap();
        assert_eq!(
            client.send("   \n\t  "),
            Outcome::Refused("Enter feedback before sending.".into())
        );
        assert_no_io(&listener);
    }

    #[test]
    fn missing_or_invalid_author_uuid_is_refused_before_io() {
        let (_dir, connection, listener) = served_connection();
        let origin = connection.identity().clone();
        for bad_author in [None, Some("not-a-uuid")] {
            let client =
                Client::new(connection.clone(), &origin, response_item(1, bad_author)).unwrap();
            assert!(matches!(client.send("Please check"), Outcome::Refused(_)));
        }
        assert_no_io(&listener);
    }

    #[test]
    fn zero_or_overflow_record_id_is_refused_before_io() {
        let (_dir, connection, listener) = served_connection();
        let origin = connection.identity().clone();
        for bad_id in [0, (i64::MAX as u64) + 1] {
            let client = Client::new(
                connection.clone(),
                &origin,
                response_item(bad_id, Some(AUTHOR_UUID)),
            )
            .unwrap();
            assert_eq!(
                client.send("Check this"),
                Outcome::Refused("This record has an invalid reference.".into())
            );
        }
        assert_no_io(&listener);
    }

    #[test]
    fn author_revalidation_404_refuses_response_feedback() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(listener, vec![(404, "{}".into())]);
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Please revise");
        let requests = server.join().unwrap();
        assert_eq!(requests[0].0, "GET /api/responses/42 HTTP/1.1");
        assert!(matches!(outcome, Outcome::Refused(msg) if msg.contains("no longer available")));
    }

    #[test]
    fn author_revalidation_404_refuses_document_feedback() {
        for (id, expected_path) in [
            (
                77,
                format!("GET /api/documents/{DOCUMENT_UUID}/revisions?before=78&limit=1 HTTP/1.1"),
            ),
            (
                i64::MAX as u64,
                format!("GET /api/documents/{DOCUMENT_UUID}/revisions?limit=1 HTTP/1.1"),
            ),
        ] {
            let (_dir, connection, listener) = served_connection();
            let server = serve_requests(listener, vec![(404, "{}".into())]);
            let origin = connection.identity().clone();
            let client = Client::new(connection, &origin, document_item(id)).unwrap();
            let outcome = client.send("Clarify section 2");
            let requests = server.join().unwrap();
            assert_eq!(requests[0].0, expected_path);
            assert!(
                matches!(outcome, Outcome::Refused(msg) if msg.contains("no longer available"))
            );
        }
    }

    #[test]
    fn invalid_document_uuid_is_refused_before_io() {
        let (_dir, connection, listener) = served_connection();
        let origin = connection.identity().clone();
        let mut item = document_item(77);
        if let ReportContent::Document(metadata) = &mut item.content {
            metadata.document_id = "doc-1".into();
        }
        let client = Client::new(connection, &origin, item).unwrap();
        assert_eq!(
            client.send("Clarify section 2"),
            Outcome::Refused("This record has an invalid reference.".into())
        );
        assert_no_io(&listener);
    }

    #[test]
    fn document_feedback_revalidates_historical_revision_without_html() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (
                    200,
                    serde_json::json!({
                        "items": [{
                            "revision_id": "77",
                            "author_id": AUTHOR_UUID,
                            "agent_name": "writer-renamed",
                        }]
                    })
                    .to_string(),
                ),
                (
                    200,
                    serde_json::json!({
                        "ok": true,
                        "queued": false,
                        "outcome": "delivered",
                        "detail": "Delivered to writer-renamed"
                    })
                    .to_string(),
                ),
            ],
        );
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, document_item(77)).unwrap();
        let outcome = client.send("Clarify section 2");
        let requests = server.join().unwrap();
        assert_eq!(
            outcome,
            Outcome::Accepted("Delivered to writer-renamed".into())
        );
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].0,
            format!("GET /api/documents/{DOCUMENT_UUID}/revisions?before=78&limit=1 HTTP/1.1")
        );
        assert_eq!(requests[1].0, "POST /api/messages HTTP/1.1");
        let posted: serde_json::Value = serde_json::from_slice(&requests[1].2).unwrap();
        assert_eq!(posted["target_session"], "writer-renamed");
        assert_eq!(
            posted["message"],
            "Feedback on document revision #77 (source=/api/documents/77).\n\nClarify section 2"
        );
    }

    #[test]
    fn document_feedback_refuses_missing_wrong_or_non_string_revision() {
        let cases = [
            (serde_json::json!({ "items": [] }), "no longer available"),
            (
                serde_json::json!({
                    "items": [{"revision_id": "76", "author_id": AUTHOR_UUID, "agent_name": "writer"}]
                }),
                "no longer available",
            ),
            (
                serde_json::json!({
                    "items": [{"id": 77, "author_id": AUTHOR_UUID, "agent_name": "writer"}]
                }),
                "Could not verify the author",
            ),
            (
                serde_json::json!({
                    "items": [{"revision_id": 77, "author_id": AUTHOR_UUID, "agent_name": "writer"}]
                }),
                "Could not verify the author",
            ),
            (
                serde_json::json!({
                    "items": [["77", AUTHOR_UUID, "writer"]]
                }),
                "Could not verify the author",
            ),
            (
                serde_json::json!([[{
                    "revision_id": "77",
                    "author_id": AUTHOR_UUID,
                    "agent_name": "writer"
                }]]),
                "Could not verify the author",
            ),
            (
                serde_json::json!({
                    "items": [{"revision_id": "77", "author_id": OTHER_UUID, "agent_name": "writer"}]
                }),
                "author changed",
            ),
            (
                serde_json::json!({
                    "items": [{"revision_id": "77", "author_id": AUTHOR_UUID, "agent_name": null}]
                }),
                "no longer registered",
            ),
        ];

        for (body, expected) in cases {
            let (_dir, connection, listener) = served_connection();
            let server = serve_requests(listener, vec![(200, body.to_string())]);
            let origin = connection.identity().clone();
            let client = Client::new(connection, &origin, document_item(77)).unwrap();
            let outcome = client.send("Clarify section 2");
            let requests = server.join().unwrap();
            assert_eq!(requests.len(), 1);
            assert!(
                matches!(outcome, Outcome::Refused(msg) if msg.contains(expected)),
                "expected refusal containing {expected:?}"
            );
        }
    }

    #[test]
    fn author_revalidation_binding_mismatch_refuses_feedback() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![(409, r#"{"detail":{"code":"binding_mismatch"}}"#.into())],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Looks good");
        server.join().unwrap();
        assert!(matches!(outcome, Outcome::Refused(msg) if msg.contains("profile binding")));
    }

    #[test]
    fn author_revalidation_rejects_mismatched_author_id() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![(
                200,
                serde_json::json!({
                    "id": 42,
                    "author_id": OTHER_UUID,
                    "agent_name": "worker",
                })
                .to_string(),
            )],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Update table");
        server.join().unwrap();
        assert!(matches!(outcome, Outcome::Refused(msg) if msg.contains("author changed")));
    }

    #[test]
    fn author_revalidation_rejects_unregistered_agent() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(listener, vec![(200, valid_author_body(42, None))]);
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Update table");
        server.join().unwrap();
        assert!(matches!(outcome, Outcome::Refused(msg) if msg.contains("no longer registered")));
    }

    #[test]
    fn delivered_feedback_posts_revalidated_agent_name_with_reference_header() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker-renamed"))),
                (
                    200,
                    serde_json::json!({
                        "ok": true,
                        "queued": false,
                        "outcome": "delivered",
                        "detail": "Delivered to worker-renamed"
                    })
                    .to_string(),
                ),
            ],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Please add benchmarks");
        let requests = server.join().unwrap();
        assert_eq!(
            outcome,
            Outcome::Accepted("Delivered to worker-renamed".into())
        );
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].0, "POST /api/messages HTTP/1.1");
        let posted: serde_json::Value = serde_json::from_slice(&requests[1].2).unwrap();
        assert_eq!(posted["target_session"], "worker-renamed");
        assert_eq!(posted["from_entity"], "agent-interface-app");
        assert_eq!(posted["priority"], false);
        assert_eq!(
            posted["message"],
            "Feedback on response #42 (source=/api/responses/42).\n\nPlease add benchmarks"
        );
    }

    #[test]
    fn a_note_goes_to_the_agent_it_was_dropped_on_as_written() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![(
                200,
                serde_json::json!({
                    "ok": false,
                    "queued": true,
                    "outcome": "agent_working",
                    "detail": "Kept for leo"
                })
                .to_string(),
            )],
        );
        let outcome = tell(&connection, "leo", "P3 follow-ups\n\nAsk leo first.");
        let requests = server.join().unwrap();
        assert_eq!(outcome, Outcome::Accepted("Kept for leo".into()));
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, "POST /api/messages HTTP/1.1");
        let posted: serde_json::Value = serde_json::from_slice(&requests[0].2).unwrap();
        assert_eq!(posted["target_session"], "leo");
        assert_eq!(posted["from_entity"], "agent-interface-app");
        assert_eq!(posted["message"], "P3 follow-ups\n\nAsk leo first.");
    }

    #[test]
    fn an_empty_note_or_a_name_that_is_no_agents_is_refused_before_io() {
        let (_dir, connection, listener) = served_connection();
        assert!(matches!(
            tell(&connection, "leo", " \n "),
            Outcome::Refused(_)
        ));
        assert!(matches!(
            tell(&connection, "../leo", "hi"),
            Outcome::Refused(_)
        ));
        assert_no_io(&listener);
    }

    #[test]
    fn delivered_feedback_strips_control_chars_from_accepted_detail() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker"))),
                (
                    200,
                    serde_json::json!({
                        "ok": true,
                        "queued": false,
                        "outcome": "delivered",
                        "detail": "Delivered\x07\nto worker"
                    })
                    .to_string(),
                ),
            ],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Please add benchmarks");
        server.join().unwrap();
        assert_eq!(outcome, Outcome::Accepted("Deliveredto worker".into()));
    }

    #[test]
    fn queued_feedback_returns_accepted_detail() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker"))),
                (
                    200,
                    serde_json::json!({
                        "ok": false,
                        "queued": true,
                        "outcome": "queued",
                        "detail": "Queued for worker"
                    })
                    .to_string(),
                ),
            ],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Check later");
        server.join().unwrap();
        assert_eq!(outcome, Outcome::Accepted("Queued for worker".into()));
    }

    #[test]
    fn message_access_refusal_returns_refused() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker"))),
                (403, "{}".into()),
            ],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Check later");
        server.join().unwrap();
        assert!(
            matches!(outcome, Outcome::Refused(msg) if msg.contains("refused this app's access"))
        );
    }

    #[test]
    fn message_validation_refusal_returns_refused() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker"))),
                (422, "{}".into()),
            ],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Check later");
        server.join().unwrap();
        assert!(matches!(outcome, Outcome::Refused(msg) if msg.contains("refused this feedback")));
    }

    #[test]
    fn message_binding_refusal_returns_refused() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker"))),
                (409, r#"{"detail":{"code":"binding_mismatch"}}"#.into()),
            ],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Check later");
        server.join().unwrap();
        assert!(matches!(outcome, Outcome::Refused(msg) if msg.contains("profile binding")));
    }

    #[test]
    fn message_server_error_returns_unknown() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker"))),
                (500, "{}".into()),
            ],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Check later");
        server.join().unwrap();
        assert!(matches!(outcome, Outcome::Unknown(msg) if msg.contains("could not be confirmed")));
    }

    #[test]
    fn malformed_delivery_reply_returns_unknown() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker"))),
                (200, "not-json".into()),
            ],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Check later");
        server.join().unwrap();
        assert!(matches!(outcome, Outcome::Unknown(msg) if msg.contains("could not be confirmed")));
    }

    #[test]
    fn delivery_failed_outcome_returns_needs_checking_unknown() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker"))),
                (
                    200,
                    serde_json::json!({
                        "ok": false,
                        "queued": false,
                        "outcome": "delivery_failed",
                        "detail": "pane closed"
                    })
                    .to_string(),
                ),
            ],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Check later");
        server.join().unwrap();
        assert_eq!(
            outcome,
            Outcome::Unknown("Delivery needs checking. pane closed".into())
        );
    }

    #[test]
    fn a_failed_attempt_core_queued_is_accepted() {
        let reply = serde_json::json!({
            "ok": false,
            "queued": true,
            "outcome": "delivery_failed",
            "detail": "Queued for worker"
        })
        .to_string();
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, reply.clone()),
                (200, valid_author_body(42, Some("worker"))),
                (200, reply),
            ],
        );
        assert_eq!(
            tell_registration(
                &connection,
                "worker",
                "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
                "Restart"
            ),
            RegistrationTell::Asked("Queued for worker".into())
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Look again");
        server.join().unwrap();
        assert_eq!(outcome, Outcome::Accepted("Queued for worker".into()));
    }

    #[test]
    fn ambiguous_delivery_outcome_returns_unconfirmed_unknown() {
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker"))),
                (
                    200,
                    serde_json::json!({
                        "ok": false,
                        "queued": false,
                        "outcome": "pending",
                        "detail": "still routing"
                    })
                    .to_string(),
                ),
            ],
        );
        let origin = connection.identity().clone();
        let client =
            Client::new(connection, &origin, response_item(42, Some(AUTHOR_UUID))).unwrap();
        let outcome = client.send("Check later");
        server.join().unwrap();
        assert_eq!(
            outcome,
            Outcome::Unknown("Delivery could not be confirmed. still routing".into())
        );
    }

    #[test]
    fn send_with_request_id_posts_header_checks_target_and_aborts_on_before_post_err() {
        let req_id = "0190c3a2c1107a3b8c9d0e1f2a3b4c5d";
        let delivered = serde_json::json!({
            "ok": true,
            "queued": false,
            "outcome": "delivered",
            "detail": "Delivered"
        })
        .to_string();
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (200, valid_author_body(42, Some("worker"))),
                (200, delivered.clone()),
                (200, valid_author_body(42, Some("renamed-worker"))),
                (200, valid_author_body(42, Some("worker"))),
                (200, delivered),
            ],
        );
        let origin = connection.identity().clone();
        let client = Client::new(
            connection.clone(),
            &origin,
            response_item(42, Some(AUTHOR_UUID)),
        )
        .unwrap();

        let mut hooked = None;
        let ok = client.send_with_request_id("Hello", req_id, None, false, |target, msg| {
            hooked = Some((target.to_owned(), msg.to_owned()));
            Ok(())
        });
        assert_eq!(ok, Outcome::Accepted("Delivered".into()));
        assert_eq!(hooked.as_ref().map(|(t, _)| t.as_str()), Some("worker"));

        // Target rename blocks replay before POST /api/messages.
        let renamed =
            client.send_with_request_id("Hello", req_id, Some("worker"), true, |_, _| Ok(()));
        assert!(matches!(renamed, Outcome::Refused(msg) if msg.contains("author name changed")));

        // before_post Err aborts before POST /api/messages.
        let aborted = client.send_with_request_id("Hello", req_id, Some("worker"), true, |_, _| {
            Err("Could not persist request".into())
        });
        assert_eq!(
            aborted,
            Outcome::Refused("Could not persist request".into())
        );

        // tell() remains unchanged without X-Agent-Interface-Request-ID.
        assert_eq!(
            tell(&connection, "worker", "note"),
            Outcome::Accepted("Delivered".into())
        );

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 5);
        assert_eq!(requests[1].0, "POST /api/messages HTTP/1.1");
        assert!(
            requests[1]
                .1
                .to_ascii_lowercase()
                .contains(&format!("x-agent-interface-request-id: {req_id}"))
        );
        assert_eq!(requests[4].0, "POST /api/messages HTTP/1.1");
        assert!(
            !requests[4]
                .1
                .to_ascii_lowercase()
                .contains("x-agent-interface-request-id:")
        );
    }

    /// Core can refuse at the author's record or at the message. A first try didn't
    /// go through then; whether the one before a repeat did isn't known.
    #[test]
    fn a_repeat_while_the_home_moves_leaves_the_earlier_feedback_unknown() {
        let moved = || (409, r#"{"detail":{"code":"home_moved"}}"#.to_owned());
        let author = || (200, valid_author_body(42, Some("worker")));
        let (_dir, connection, listener) = served_connection();
        let replies = vec![moved(), author(), moved(), moved(), author(), moved()];
        let server = serve_requests(listener, replies);
        let origin = connection.identity().clone();
        let item = response_item(42, Some(AUTHOR_UUID));
        let client = Client::new(connection, &origin, item).unwrap();
        let id = "0190c3a2c1107a3b8c9d0e1f2a3b4c5d";
        let mut said = Vec::new();
        for uncertain in [false, false, true, true] {
            said.push(client.send_with_request_id("Hello", id, None, uncertain, |_, _| Ok(())));
        }
        server.join().unwrap();
        let first = Outcome::Refused(Error::HomeMoved.home_refusal().unwrap().into());
        let repeat = Outcome::Refused(Error::HomeMoved.home_repeated().unwrap().into());
        assert_eq!(said, [first.clone(), first, repeat.clone(), repeat]);
    }

    #[test]
    fn tell_registration_matches_fixture_and_separates_asked_registration_changed_and_unknown() {
        let fixture_req: serde_json::Value = serde_json::from_str(include_str!(
            "profiles/access/fixtures/tell-expected-registration.json"
        ))
        .unwrap();
        let reg_changed_body =
            include_str!("profiles/access/fixtures/error-tell-registration-changed.json");
        let reg = fixture_req["expected_registration_id"].as_str().unwrap();
        let target = fixture_req["target_session"].as_str().unwrap();
        let message = fixture_req["message"].as_str().unwrap();

        let (_dir, connection, listener) = served_connection();
        assert!(matches!(
            tell_registration(&connection, target, "not-a-reg", message),
            RegistrationTell::Refused(_)
        ));
        assert!(matches!(
            tell_registration(&connection, "../ops", reg, message),
            RegistrationTell::Refused(_)
        ));
        assert!(matches!(
            tell_registration(&connection, target, reg, "  \n "),
            RegistrationTell::Refused(_)
        ));
        assert_no_io(&listener);

        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(
            listener,
            vec![
                (
                    200,
                    serde_json::json!({
                        "ok": false,
                        "queued": true,
                        "outcome": "agent_working",
                        "detail": "Queued for ops"
                    })
                    .to_string(),
                ),
                (409, reg_changed_body.to_owned()),
                (
                    422,
                    serde_json::json!({"detail": {"code": "invalid", "message": "Invalid target"}})
                        .to_string(),
                ),
                (500, "{}".into()),
                (200, "not-json".into()),
                (
                    200,
                    serde_json::json!({
                        "ok": false,
                        "queued": false,
                        "outcome": "delivery_failed",
                        "detail": "Timed out"
                    })
                    .to_string(),
                ),
            ],
        );

        assert_eq!(
            tell_registration(&connection, target, reg, message),
            RegistrationTell::Asked("Queued for ops".into())
        );
        assert!(matches!(
            tell_registration(&connection, target, reg, message),
            RegistrationTell::RegistrationChanged(msg) if msg.contains("Nothing was delivered")
        ));
        assert!(matches!(
            tell_registration(&connection, target, reg, message),
            RegistrationTell::Refused(msg) if msg.contains("Invalid target") && msg.contains("Nothing was delivered")
        ));
        assert!(matches!(
            tell_registration(&connection, target, reg, message),
            RegistrationTell::Unknown(msg) if msg.contains("may have arrived")
        ));
        assert!(matches!(
            tell_registration(&connection, target, reg, message),
            RegistrationTell::Unknown(msg) if msg.contains("may have arrived")
        ));
        assert!(matches!(
            tell_registration(&connection, target, reg, message),
            RegistrationTell::Unknown(msg) if msg.contains("may have arrived") && msg.contains("Timed out")
        ));

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 6);
        assert_eq!(requests[0].0, "POST /api/messages HTTP/1.1");
        let posted: serde_json::Value = serde_json::from_slice(&requests[0].2).unwrap();
        assert_eq!(posted, fixture_req);
    }
}
