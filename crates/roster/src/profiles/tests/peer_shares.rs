use super::*;
use crate::profiles::peers::{
    Overview, Reviews, Share, ShareKind, SharePage, ShareReason, ShareSource, ShareState,
};

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("../peers/fixtures/", $name, ".json"))
    };
}

fn parse<T: serde::de::DeserializeOwned>(text: &str) -> T {
    serde_json::from_str(text).unwrap()
}

#[test]
fn the_services_share_fixtures_parse_into_the_client_shapes() {
    let overview: Overview = parse(fixture!("peer-overview"));
    assert_eq!(overview.pending_share_reviews, 1);
    // Older services sent no share count.
    let older: Overview =
        parse(r#"{"local_id":"o","invitations":[],"connections":[],"pending_reviews":0}"#);
    assert_eq!(older.pending_share_reviews, 0);

    let page: SharePage = parse(fixture!("peer-shares"));
    let states: Vec<ShareState> = page.items.iter().map(|share| share.state).collect();
    // Every state each direction takes, none read as unknown.
    assert!(!states.contains(&ShareState::Unknown));
    for state in [
        ShareState::Queued,
        ShareState::Sending,
        ShareState::Arrived,
        ShareState::Kept,
        ShareState::PendingReview,
        ShareState::Receiving,
    ] {
        assert!(states.contains(&state), "{state:?}");
    }
    assert!(
        page.items
            .iter()
            .all(|share| share.kind != ShareKind::Unknown)
    );
    assert!(
        page.items
            .iter()
            .filter(|share| share.reason.is_some())
            .all(|share| share.reason != Some(ShareReason::Unknown))
    );
    assert!(
        page.items
            .iter()
            .any(|share| matches!(share.source, Some(ShareSource::Sheet { .. })))
    );
    assert!(page.items.iter().any(|share| matches!(
        share.source,
        Some(ShareSource::Document {
            document_revision_id: 42
        })
    )));

    let reviews: Reviews = parse(fixture!("peer-reviews-shares"));
    assert_eq!(reviews.items.len(), 1);
    assert_eq!(reviews.shares.len(), 2);
    assert!(
        reviews
            .shares
            .iter()
            .all(|share| share.state == ShareState::PendingReview && share.review_arrival.is_some())
    );
    // A review page before shares had none.
    let older: Reviews = parse(fixture!("peer-reviews"));
    assert!(older.shares.is_empty());

    let actions: Value = parse(fixture!("peer-share-actions"));
    for key in [
        "share_document",
        "share_sheet",
        "keep_incoming",
        "decline_incoming",
    ] {
        serde_json::from_value::<Share>(actions[key]["response"].clone()).unwrap();
    }
    let flows: Value = parse(fixture!("peer-share-flows"));
    for (flow, steps) in flows.as_object().unwrap() {
        for step in steps.as_array().unwrap() {
            let share: Share = serde_json::from_value(step["share"].clone()).unwrap();
            assert_ne!(share.state, ShareState::Unknown, "{flow}");
        }
        // Each flow ends.
        let last: Share =
            serde_json::from_value(steps.as_array().unwrap().last().unwrap()["share"].clone())
                .unwrap();
        assert!(last.state.ended(), "{flow}");
    }
    let unknown: Share = serde_json::from_value({
        let mut share = actions["share_document"]["response"].clone();
        share["state"] = "later".into();
        share["kind"] = "deck".into();
        share["reason"] = "future".into();
        share["source"] = serde_json::json!({"deck_id": "d1"});
        share
    })
    .unwrap();
    assert_eq!(unknown.source, Some(ShareSource::Unknown {}));
    assert_eq!(
        (unknown.state, unknown.kind, unknown.reason),
        (
            ShareState::Unknown,
            ShareKind::Unknown,
            Some(ShareReason::Unknown)
        )
    );
}

#[test]
fn peer_share_routes_enforce_generation_origin_and_refusal_guards() {
    use crate::profiles::peers::{KeepError, Kept, NO_AGENT, NO_ROOM, Shared, Verdict};

    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let peer_id = format!("v1:{}", "a".repeat(64));
    let share_json = |gen_id: &str, share_id: &str, state: &str| {
        json!({
            "connection": {"peer_id": peer_id, "generation": gen_id},
            "share_id": share_id,
            "direction": "incoming",
            "kind": "document",
            "title": "Report",
            "size_bytes": 120,
            "content_sha256": "0".repeat(64),
            "state": state,
            "submitted_at": "2026-01-01T00:00:00Z",
            "expires_at": "2026-01-08T00:00:00Z",
        })
    };
    let doc_kept = |gen_id: &str, share_id: &str| {
        json!({
            "kind": "document",
            "record": {
                "id": 5,
                "document_id": "019a0000-0000-7000-8000-000000000001",
                "author_id": "019a0000-0000-7000-8000-000000000002",
                "author_name": "Operator",
                "agent_name": null,
                "title": "Kept doc",
                "created_at": "2026-01-01T00:00:00Z",
                "content_bytes": 12,
                "content_sha256": "0".repeat(64),
                "supersedes_id": null,
                "superseded_by": null,
                "origin": {
                    "kind": "share",
                    "connection": {"peer_id": peer_id, "generation": gen_id},
                    "share_id": share_id,
                    "peer_name": "Partner"
                }
            }
        })
    };

    let server = serve(
        listener,
        vec![
            (200, identity),
            // 1. Valid peer_shares page.
            (
                200,
                json!({"items": [share_json("gen1", "sh1", "pending_review")], "older": "cur-1"}),
            ),
            // 2. Foreign generation share -> BindingMismatch.
            (
                200,
                json!({"items": [share_json("other-gen", "sh2", "pending_review")], "older": null}),
            ),
            // 3. share_with_peer (Document).
            (200, share_json("gen1", "sh-doc", "queued")),
            // 4. share_with_peer (Sheet with revision).
            (200, share_json("gen1", "sh-sheet", "queued")),
            // 5. review_peer_share (Keep).
            (200, share_json("gen1", "sh1", "kept")),
            // 6. keep_peer_share_as (valid Document with matching share origin).
            (200, doc_kept("gen1", "sh1")),
            // 7. keep_peer_share_as (mismatched origin -> BindingMismatch).
            (200, doc_kept("gen1", "sh-other")),
            // 8. keep_peer_share_as (asked for Sheet with owner, server returned Document -> Error::Invalid).
            (200, doc_kept("gen1", "sh1")),
            // 9. keep_peer_share_as (503 calculation_busy -> KeepError::Busy).
            (
                503,
                json!({"detail": {"code": "calculation_busy", "message": "busy"}}),
            ),
            // 10. keep_peer_share_as (507 bare -> KeepError::Refused(NO_ROOM)).
            (507, json!({})),
            // 11. keep_peer_share_as (404 bare with owner -> KeepError::Refused(NO_AGENT)).
            (404, json!({})),
            // 12. delete_peer_share.
            (200, json!({})),
        ],
    );
    let c = profile.connect().unwrap();

    let page = c.peer_shares("gen1", Some("cur-0")).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.older.as_deref(), Some("cur-1"));
    assert_eq!(
        c.peer_shares("gen1", None).err(),
        Some(Error::BindingMismatch)
    );

    c.share_with_peer("gen1", &Shared::Document { revision_id: 7 }, "k1")
        .unwrap();
    c.share_with_peer(
        "gen1",
        &Shared::Sheet {
            sheet_id: "s1",
            revision_id: Some("r2"),
        },
        "k2",
    )
    .unwrap();
    let reviewed = c
        .review_peer_share("gen1", "sh1", Verdict::Keep, "k3")
        .unwrap();
    assert_eq!(reviewed.state, ShareState::Kept);

    let kept = c.keep_peer_share_as("gen1", "sh1", None, "k4").unwrap();
    assert!(matches!(kept, Kept::Document(doc) if doc.id == 5));
    assert!(matches!(
        c.keep_peer_share_as("gen1", "sh1", None, "k5"),
        Err(KeepError::Connection(Error::BindingMismatch))
    ));
    assert!(matches!(
        c.keep_peer_share_as("gen1", "sh1", Some("worker"), "k6"),
        Err(KeepError::Connection(Error::Invalid))
    ));
    assert!(matches!(
        c.keep_peer_share_as("gen1", "sh1", Some("worker"), "k7"),
        Err(KeepError::Busy)
    ));
    assert!(matches!(
        c.keep_peer_share_as("gen1", "sh1", None, "k8"),
        Err(KeepError::Refused(reason)) if reason == NO_ROOM
    ));
    assert!(matches!(
        c.keep_peer_share_as("gen1", "sh1", Some("worker"), "k9"),
        Err(KeepError::Refused(reason)) if reason == NO_AGENT
    ));
    c.delete_peer_share("gen1", "sh1", "k10").unwrap();
    // An ID that could leave its segment is never sent.
    assert!(matches!(
        c.keep_peer_share_as("gen1", "..", None, "k11"),
        Err(KeepError::Connection(Error::Invalid))
    ));

    let requests = server.join().unwrap();
    let body = |at: usize| -> Value {
        serde_json::from_str(requests[at].split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    assert!(requests[1].starts_with("get /api/peer-connections/gen1/shares?before=cur-0 "));
    assert!(requests[3].starts_with("post /api/peer-connections/gen1/shares "));
    assert_eq!(body(3), json!({"document": {"revision_id": 7}}));
    assert!(requests[4].starts_with("post /api/peer-connections/gen1/shares "));
    assert_eq!(
        body(4),
        json!({"sheet": {"sheet_id": "s1", "revision_id": "r2"}})
    );
    assert!(requests[5].starts_with("post /api/peer-connections/gen1/shares/sh1/review "));
    assert_eq!(body(5), json!({"decision": "pass"}));
    assert!(requests[6].starts_with("post /api/peer-connections/gen1/shares/sh1/keep-as "));
    assert_eq!(body(6), json!({}));
    assert!(requests[8].starts_with("post /api/peer-connections/gen1/shares/sh1/keep-as "));
    assert_eq!(body(8), json!({"agent": "worker"}));
    assert!(requests[12].starts_with("delete /api/peer-connections/gen1/shares/sh1 "));
}
