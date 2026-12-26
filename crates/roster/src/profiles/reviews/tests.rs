use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::{Value as Json, json};

const FINDINGS: &str = "019b8bfa9c207d118a3b4c5d6e7f8a10";
const APPROVED: &str = "019b8be102f07c019b4c5d6e7f8a9b20";
const FAILED: &str = "019b8bd051a07b128c5d6e7f8a9b0c30";

/// The service's own fixtures, copied byte for byte.
fn fixture(name: &str) -> Json {
    serde_json::from_str(match name {
        "list" => include_str!("fixtures/reviews-list.json"),
        "findings" => include_str!("fixtures/review-completed-findings.json"),
        "approved" => include_str!("fixtures/review-approved.json"),
        "failed" => include_str!("fixtures/review-failed-no-verdict.json"),
        "changed" => include_str!("fixtures/stream-reviews-changed.json"),
        _ => panic!("no fixture {name}"),
    })
    .unwrap()
}

#[test]
fn the_list_is_read_a_page_at_a_time_from_the_cursor_the_service_gave() {
    let (connection, server) = served(vec![
        (200, fixture("list")),
        (200, json!({"items": [], "next_before": null})),
    ]);
    let page = connection.reviews(None).unwrap();
    let states: Vec<State> = page.items.iter().map(|review| review.state).collect();
    assert_eq!(states, [State::Queued, State::Running]);
    let [queued, running] = &page.items[..] else {
        panic!("{page:?}");
    };
    // Queued, its commits are still to be resolved.
    assert_eq!((&queued.base, &queued.head), (&None, &None));
    assert_eq!(
        (queued.base_ref.as_str(), queued.head_ref.as_str()),
        ("develop", "feat/checkout-totals")
    );
    assert_eq!(queued.requester.agent_id, None);
    assert_eq!(running.requester.name, "web-app");
    assert!(running.requester.agent_id.is_some());

    let cursor = page.next_before.unwrap();
    let last = connection.reviews(Some(&cursor)).unwrap();
    assert_eq!((last.items.len(), last.next_before), (0, None));

    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/reviews?limit=50 HTTP/1.1\r\n"));
    assert!(requests[2].starts_with(&format!(
        "GET /api/reviews?limit=50&before={cursor} HTTP/1.1\r\n"
    )));
}

#[test]
fn a_review_is_read_with_its_findings_verdict_failure_and_usage() {
    // An older service can omit both captured and parse_error.
    let mut older = fixture("approved");
    older.as_object_mut().unwrap().remove("captured");
    let (connection, server) = served(vec![
        (200, fixture("findings")),
        (200, older),
        (200, fixture("failed")),
    ]);
    let found = connection.review(FINDINGS).unwrap();
    assert_eq!(found.review.verdict, Some(Verdict::RequestChanges));
    assert_eq!(found.review.verification, Verification::Development);
    assert_eq!(found.review.policy.version_id.as_deref(), Some("4"));
    let placed: Vec<_> = found
        .findings
        .iter()
        .map(|finding| (finding.severity, finding.file.as_deref(), finding.line))
        .collect();
    assert_eq!(
        placed,
        [
            (Severity::High, Some("src/pricing/coupons.rs"), Some(142)),
            (Severity::Low, None, None),
        ]
    );
    let usage = found.review.usage.unwrap();
    assert_eq!(
        (usage.reasoning_tokens, usage.total_tokens),
        (Some(1900), 70_000)
    );

    let approved = connection.review(APPROVED).unwrap();
    assert!(!approved.review.captured);
    assert_eq!(approved.parse_error, None);
    assert_eq!(
        (approved.review.state, approved.review.verdict),
        (State::Completed, Some(Verdict::Approve))
    );
    // Measured, without a figure for its reasoning.
    assert_eq!(approved.review.usage.unwrap().reasoning_tokens, None);

    let failed = connection.review(FAILED).unwrap();
    assert_eq!(
        (failed.review.state, failed.review.verdict),
        (State::Failed, None)
    );
    assert!(failed.review.failure.unwrap().contains("missing-branch"));
    assert_eq!((failed.review.model, failed.review.usage), (None, None));

    let requests = server.join().unwrap();
    assert!(requests[1].starts_with(&format!("GET /api/reviews/{FINDINGS} HTTP/1.1\r\n")));
}

#[test]
fn values_a_newer_service_adds_decode_as_unknown_and_keep_the_review() {
    let mut newer = fixture("findings");
    newer["state"] = json!("paused");
    newer["verdict"] = json!("approve_with_notes");
    newer["verification"] = json!("remote");
    newer["findings"][0]["severity"] = json!("blocker");
    newer["added_later"] = json!({"any": 1});
    let (connection, server) = served(vec![(200, newer)]);
    let read = connection.review(FINDINGS).unwrap();
    assert_eq!(read.review.state, State::Unknown);
    assert_eq!(read.review.verdict, Some(Verdict::Unknown));
    assert_eq!(read.review.verification, Verification::Unknown);
    assert_eq!(read.findings[0].severity, Severity::Unknown);
    server.join().unwrap();
}

#[test]
fn a_record_that_cannot_be_trusted_is_an_error_and_never_a_row_left_out() {
    let mut unreadable = fixture("list");
    unreadable["items"][1]["state"] = json!(7);
    let mut unsafe_id = fixture("list");
    unsafe_id["items"][0]["review_id"] = json!("../agents");
    let (connection, server) = served(vec![
        (200, unreadable),
        (200, unsafe_id),
        // It would be asked for again and again.
        (200, json!({"items": [], "next_before": APPROVED})),
        (
            404,
            json!({"detail": {"code": "not_found", "message": "gone"}}),
        ),
        // Another review than the one asked for.
        (200, fixture("approved")),
    ]);
    for _ in 0..3 {
        assert_eq!(connection.reviews(None), Err(Error::Invalid));
    }
    assert_eq!(connection.reviews(None), Err(Error::Refused(404)));
    assert_eq!(connection.review(FINDINGS), Err(Error::Invalid));
    // An ID that is not one never goes in a path.
    assert_eq!(connection.review("../agents"), Err(Error::Invalid));
    assert_eq!(
        connection.stop_review("../agents"),
        Err(StopFailure::Unconfirmed)
    );
    assert_eq!(server.join().unwrap().len(), 6);
}

#[test]
fn a_stop_gives_the_record_the_services_refusal_or_no_confirmation() {
    let refusal = |code: &str, message: &str| json!({"detail": {"code": code, "message": message}});
    let mut cancelled = fixture("failed");
    cancelled["state"] = json!("cancelled");
    cancelled["failure"] = json!(null);
    let (connection, server) = served(vec![
        (200, cancelled),
        (409, refusal("conflict", "the review has already ended")),
        (
            409,
            refusal("outcome_unknown", "the reviewer did not answer"),
        ),
        (500, refusal("internal", "the store failed")),
        (200, fixture("approved")),
    ]);
    let stopped = connection.stop_review(FAILED).unwrap();
    assert_eq!(stopped.review.state, State::Cancelled);
    assert_eq!(
        connection.stop_review(FAILED),
        Err(StopFailure::Refused("the review has already ended".into()))
    );
    for _ in 0..3 {
        assert_eq!(
            connection.stop_review(FAILED),
            Err(StopFailure::Unconfirmed)
        );
    }
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with(&format!("POST /api/reviews/{FAILED}/stop HTTP/1.1\r\n")));
    assert!(requests[1].ends_with("\r\n\r\n{}"));
}

#[test]
fn the_stream_names_the_review_that_changed_and_asks_for_a_read_when_it_cannot() {
    let (_directory, connection, listener) = crate::transport::tests::served_connection();
    let changed = fixture("changed");
    let body = format!(
        "event: hello\ndata: {{}}\n\nevent: {}\ndata: {}\n\nevent: reviews.changed\ndata: {{}}\n\nevent: resync\ndata: {{}}\n\n",
        changed["event"].as_str().unwrap(),
        changed["data"],
    );
    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{body}");
    let server =
        crate::transport::tests::serve_on(listener, None, reply, std::time::Duration::ZERO);
    let mut changes = Vec::new();
    let ended = connection
        .watch_reviews_with_cancel(&StreamCancel::new(), &mut |change| changes.push(change));
    assert_eq!(
        changes,
        [
            Change::Read,
            Change::Review(FINDINGS.into()),
            Change::Read,
            Change::Read,
        ]
    );
    assert_eq!(ended, Err(Error::Unavailable));
    assert!(
        server
            .join()
            .unwrap()
            .starts_with("GET /api/stream?kinds=reviews.changed,resync HTTP/1.1\r\n")
    );
}

#[test]
fn only_a_service_that_lists_the_capability_has_reviews() {
    let newer = include_bytes!("fixtures/profile-capabilities-sprint-de.json");
    let older = include_bytes!("../../views/fixtures/profile-capabilities.json");
    let expected = crate::profiles::Identity {
        profile_id: "0190c3a2b4d87e1fa2b3c4d5e6f70812".into(),
        installation_id: "5f2c9e0d1b7a4e38".into(),
        lifecycle_id: "5f2c9e0d1b7a4e38".into(),
    };
    let listed = |reply: &[u8]| {
        crate::profiles::served::verify(reply, &expected, None)
            .unwrap()
            .reviews_listed
    };
    assert!(listed(newer));
    assert!(!listed(older));
}
