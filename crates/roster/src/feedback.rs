//! Explicit user feedback on an authored record, through Backbone's message API.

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

    /// Full origin for deferred UI results, never a current-selection lookup.
    pub fn identity(&self) -> &Identity {
        self.connection.identity()
    }

    /// Validate author and submit on the same captured binding. An unknown
    /// delivery must be checked before another send.
    pub fn send(&self, text: &str) -> Outcome {
        send_using(&self.connection, &self.item, text)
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
/// The largest body, and the longest wait, for reading `content`'s record
/// to verify its author. Documents include their HTML in this endpoint; the
/// existing document wire limit accounts for JSON escaping. None of that
/// content is included in feedback. A large one can take as long to arrive
/// as when it is read.
fn bounds(content: &ReportContent) -> (usize, std::time::Duration) {
    if matches!(content, ReportContent::Document(_)) {
        (
            6 * crate::views::DOCUMENT_HTML_LIMIT + 8192,
            crate::views::DOCUMENT_WAIT,
        )
    } else {
        (4 * 1024 * 1024, std::time::Duration::from_secs(15))
    }
}

fn send_using(connection: &Connection, item: &ReportItem, text: &str) -> Outcome {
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
        ReportContent::Document(_) => format!("/api/documents/{}", item.id),
    };
    let (limit, wait) = bounds(&item.content);
    let body = match fetch(connection, &path, None, limit, wait) {
        Ok(body) => body,
        Err(Error::Refused(404)) => {
            return refused("This record is no longer available. Your feedback has not been sent.");
        }
        Err(Error::BindingRequired | Error::BindingMismatch) => {
            return refused(
                "The Agent Backbone profile binding was refused. Your feedback has not been sent.",
            );
        }
        _ => return refused("Could not verify the author. Your feedback has not been sent."),
    };
    let Ok(author) = serde_json::from_slice::<Author>(&body) else {
        return refused("Could not verify the author. Your feedback has not been sent.");
    };
    if author.id != item.id || author.author_id != author_id {
        return refused("The record's author changed. Reopen it before sending.");
    }
    let Some(target) = author.agent_name.filter(|name| valid_agent(name)) else {
        return refused("This author is no longer registered. Your feedback has not been sent.");
    };
    let message = format!("{}\n\n{text}", reference(item));
    deliver(connection, &target, &message, "feedback")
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
    deliver(connection, agent, text, "note")
}

/// Post `message` to `target` once; `what` names it in a refusal.
fn deliver(connection: &Connection, target: &str, message: &str, what: &str) -> Outcome {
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
    let body = match fetch(
        connection,
        "/api/messages",
        Some(body),
        65536,
        std::time::Duration::from_secs(15),
    ) {
        Ok(body) => body,
        Err(Error::Refused(401 | 403)) => {
            return refused(format!(
                "Agent Backbone refused this app's access. Your {what} has not been sent."
            ));
        }
        Err(Error::Refused(404 | 413 | 422)) => {
            return refused(format!(
                "Agent Backbone refused this {what}. Your text is kept here."
            ));
        }
        Err(Error::BindingRequired | Error::BindingMismatch) => {
            return refused(format!(
                "The Agent Backbone profile binding was refused. Your {what} has not been sent."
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
    if delivery.outcome == "delivery_failed" {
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
                document_id: "doc-1".into(),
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
        let (_dir, connection, listener) = served_connection();
        let server = serve_requests(listener, vec![(404, "{}".into())]);
        let origin = connection.identity().clone();
        let client = Client::new(connection, &origin, document_item(77)).unwrap();
        let outcome = client.send("Clarify section 2");
        let requests = server.join().unwrap();
        assert_eq!(requests[0].0, "GET /api/documents/77 HTTP/1.1");
        assert!(matches!(outcome, Outcome::Refused(msg) if msg.contains("no longer available")));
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
}
