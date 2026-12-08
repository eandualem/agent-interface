//! Unit tests for the conversation component.

use super::*;
use agent_interface_roster::conversations::Body;

fn page(ids: &[u64], older: Option<&str>) -> stored::Conversation {
    let entries: Vec<_> = ids
        .iter()
        .map(|id| {
            serde_json::json!({"id": id, "kind": "message", "created_at": "2026-10-27T14:00:00Z",
                "author": {"type": "owner"}, "text": "hi"})
        })
        .collect();
    serde_json::from_value(serde_json::json!({
        "kind": "response", "artifact_id": "1",
        "responsible": {"agent_id": "a", "name": "builder", "status": "active"},
        "total": 0, "unread": 0, "read_through": null,
        "entries": entries, "older": older, "newer": null
    }))
    .unwrap()
}

#[test]
fn redelivery_repeats_only_the_unconfirmed_entrys_request() {
    use crate::roster::content::tests::{Reply, provider};
    use serde_json::json;

    let (capture, requests) = std::sync::mpsc::channel();
    let reply = |entry, status, body| Reply {
        capture: Some(capture.clone()),
        ..Reply::post(
            &format!("/api/conversations/response/1/messages/{entry}/redeliver"),
            status,
            body,
        )
    };
    let rate_limited =
        json!({"result":"refused","error":"rate_limited","message":"Try again later."});
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply {
                drop_reply: true,
                ..reply(1, 200, json!(null))
            },
            reply(2, 429, rate_limited.clone()),
            reply(2, 200, json!({"result": "already_pending"})),
            reply(1, 429, rate_limited),
            reply(1, 409, json!({"detail": {"code": "request_conflict"}})),
            reply(1, 200, json!({"result": "already_pending"})),
        ],
    );
    let client = stored::Client::new(
        connection.clone(),
        connection.identity(),
        Kind::Response,
        "1".into(),
    )
    .unwrap();
    let mut states = HashMap::new();
    let attempt = |states: &mut HashMap<_, _>, entry| {
        let (id, previously_unconfirmed) = Redelivery::begin(states, entry).unwrap();
        assert!(Redelivery::begin(states, entry).is_none());
        let (state, _) = Redelivery::send(&client, entry, id, previously_unconfirmed);
        states.insert(entry, state);
        requests.try_recv().unwrap()
    };

    let original = attempt(&mut states, 1);
    assert!(matches!(states[&1], Redelivery::Unconfirmed { .. }));
    assert_eq!(original.1, b"{}");
    let refused_first = attempt(&mut states, 2);
    assert_ne!(refused_first.0, original.0);
    assert_eq!(states[&2], Redelivery::Note("Try again later.".into()));
    assert_ne!(attempt(&mut states, 2).0, refused_first.0);
    assert_eq!(attempt(&mut states, 1), original);
    assert!(
        matches!(&states[&1], Redelivery::Unconfirmed { refusal: Some(why), .. } if why == "Try again later.")
    );
    assert_eq!(attempt(&mut states, 1), original);
    assert!(matches!(states[&1], Redelivery::Note(_)));
    assert_ne!(attempt(&mut states, 1).0, original.0);
    assert!(matches!(states[&1], Redelivery::Queued(_)));
    server.join().unwrap();
}

#[test]
fn apply_older_and_settle_preserve_precedence_and_missing_notes() {
    let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
    let origin = connection.identity().clone();
    let make_entry = |id: u64, text: &str, delivery: &str| -> stored::Entry {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "kind": "message",
            "created_at": "2026-10-27T14:00:00Z",
            "author": {"type": "owner"},
            "text": text,
            "delivery": delivery,
        }))
        .unwrap()
    };

    let now = std::time::Instant::now();
    let before = now.checked_sub(Duration::from_secs(10)).unwrap();
    let after = now + Duration::from_secs(10);

    let unconfirmed = |since| Redelivery::Unconfirmed {
        request: "saved".into(),
        since,
        refusal: None,
    };
    let mut initial_page = page(&[], None);
    initial_page.entries = vec![
        make_entry(2, "page-dup-2", "failed"),
        make_entry(10, "page-10", "delivered"),
        make_entry(11, "page-11", "delivered"),
        make_entry(12, "page-12", "failed"),
        make_entry(13, "page-13", "future-status"),
    ];
    let mut stored = Stored {
        supported: Some(true),
        page: Some(initial_page),
        fetched: vec![2, 10],
        earlier: vec![
            make_entry(1, "earlier-1", "failed"),
            make_entry(2, "earlier-dup-2", "failed"),
            make_entry(3, "earlier-3", "failed"),
        ],
        redelivery: HashMap::from([
            (1, Redelivery::Note("still failed".into())),
            (2, Redelivery::Note("delivered now".into())),
            (99, Redelivery::Note("not loaded".into())),
            (3, Redelivery::Queued(before)),
            (4, Redelivery::Queued(before)), // missing from stored, present in older -> settles!
            (5, Redelivery::Queued(after)),  // queued after read started -> kept!
            (10, unconfirmed(before)),
            (11, unconfirmed(after)),
            (12, unconfirmed(before)),
            (13, unconfirmed(before)),
        ]),
        ..Stored::new(
            stored::Client::new(connection, &origin, Kind::Response, "1".into()).unwrap(),
            Kind::Response,
        )
    };

    let older = vec![
        make_entry(2, "first-dup-update", "failed"),
        make_entry(2, "last-dup-update", "delivered"),
        make_entry(3, "settled-3", "delivered"),
        make_entry(4, "not-in-stored-4", "delivered"),
        make_entry(5, "after-start-5", "delivered"),
    ];
    let mut returned = vec![10, 11, 12, 13];
    stored.apply_older(older, &mut returned);
    stored.settle(now, &returned);

    // Last returned entry wins for ID 2, and updates `earlier` (first match) leaving `page` untouched.
    assert!(matches!(
        &stored.earlier[1].body,
        Body::Message { text, delivery: Some(stored::Delivery::Delivered), .. }
            if text == "last-dup-update"
    ));
    assert!(matches!(
        &stored.page.as_ref().unwrap().entries[0].body,
        Body::Message { text, delivery: Some(stored::Delivery::Failed), .. }
            if text == "page-dup-2"
    ));
    // Still-failed note (1), missing-entry note (99), and post-start queued (5) remain;
    // delivered note (2), pre-start queued (3), and missing-from-stored queued (4) are removed.
    assert_eq!(
        stored.redelivery.get(&1),
        Some(&Redelivery::Note("still failed".into()))
    );
    assert!(!stored.redelivery.contains_key(&2));
    assert!(!stored.redelivery.contains_key(&3));
    assert!(!stored.redelivery.contains_key(&4));
    assert_eq!(stored.redelivery.get(&5), Some(&Redelivery::Queued(after)));
    assert!(!stored.redelivery.contains_key(&10));
    assert_eq!(stored.redelivery.get(&11), Some(&unconfirmed(after)));
    assert_eq!(stored.redelivery.get(&12), Some(&unconfirmed(before)));
    assert_eq!(stored.redelivery.get(&13), Some(&unconfirmed(before)));
    assert_eq!(
        stored.redelivery.get(&99),
        Some(&Redelivery::Note("not loaded".into()))
    );
}

#[test]
fn stored_receive_preserves_locally_sent_entries_bridges_overlap_and_drops_earlier_on_gap() {
    let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
    let origin = connection.identity().clone();
    let mut stored = Stored::new(
        stored::Client::new(connection, &origin, Kind::Response, "1".into()).unwrap(),
        Kind::Response,
    );

    // Initial page sets earlier_cursor and fetched IDs.
    stored.receive(page(&[10, 11], Some("cur-1")));
    assert_eq!(stored.last(), Some(11));
    assert_eq!(stored.earlier_cursor.as_deref(), Some("cur-1"));

    // Simulate a locally sent entry (id 15, not in `fetched`) appended to the page.
    let local_sent = page(&[15], None).entries.pop().unwrap();
    stored.page.as_mut().unwrap().entries.push(local_sent);

    // Next overlapping poll (11, 12) preserves local entry 15 (newer than 12) and moves scrolled-off 10 into `earlier`.
    stored.receive(page(&[11, 12], Some("cur-2")));
    assert_eq!(stored.last(), Some(12));
    assert_eq!(
        stored.earlier.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![10]
    );
    assert_eq!(
        stored
            .page
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .map(|e| e.id)
            .collect::<Vec<_>>(),
        vec![11, 12, 15]
    );
    // Continuity preserved: earlier_cursor stays at the older page's cursor.
    assert_eq!(stored.earlier_cursor.as_deref(), Some("cur-1"));

    // A non-overlapping page with `older: Some(...)` indicates a gap: clears `earlier` and resets `earlier_cursor`.
    stored.receive(page(&[40, 41], Some("cur-gap")));
    assert!(stored.earlier.is_empty());
    assert_eq!(stored.earlier_cursor.as_deref(), Some("cur-gap"));
    // Entry 15 is older than newest (41), so it is no longer carried as unsynced local tail.
    assert_eq!(
        stored
            .page
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .map(|e| e.id)
            .collect::<Vec<_>>(),
        vec![40, 41]
    );
}

#[test]
fn stored_unsettled_rotates_in_chunks_of_fifty_and_kept_images_prioritize_requested() {
    let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
    let origin = connection.identity().clone();
    let mut stored = Stored::new(
        stored::Client::new(connection, &origin, Kind::Response, "1".into()).unwrap(),
        Kind::Response,
    );

    // 60 unsettled entries (Pending / Held / tracked in redelivery) plus 10 delivered entries.
    for id in 1..=70u64 {
        let delivery = if id <= 30 {
            "pending"
        } else if id <= 55 {
            "held"
        } else {
            "delivered"
        };
        stored.earlier.push(
            serde_json::from_value(serde_json::json!({
                "id": id,
                "kind": "message",
                "created_at": "2026-10-27T14:00:00Z",
                "author": {"type": "owner"},
                "text": "msg",
                "delivery": delivery,
            }))
            .unwrap(),
        );
    }
    for id in 56..=60u64 {
        stored
            .redelivery
            .insert(id, Redelivery::Note("retry me".into()));
    }

    let first = stored.unsettled();
    assert_eq!(first.len(), 50);
    assert_eq!(first[0], 1);
    assert_eq!(first[49], 50);

    // Second poll rotates through the remaining 10 and wraps around to fill 50.
    let second = stored.unsettled();
    assert_eq!(second.len(), 50);
    assert_eq!(second[0], 51);
    assert_eq!(second[9], 60);
    assert_eq!(second[10], 1);

    // images_busy prioritizes loading over sending.
    assert_eq!(attachments::images_busy(2, true), Some("Adding images…"));
    assert_eq!(attachments::images_busy(0, true), Some("Sending images…"));
    assert_eq!(attachments::images_busy(0, false), None);

    // kept_images puts still-held requested IDs latest-first, then newest held IDs up to SHOWN_IMAGES without duplicates.
    let total_held = SHOWN_IMAGES + 10;
    let held_owned: Vec<String> = (1..=total_held).map(|i| format!("img-{i}")).collect();
    let held: Vec<&str> = held_owned.iter().map(String::as_str).collect();
    let tail_a = format!("img-{}", SHOWN_IMAGES + 3);
    let tail_b = format!("img-{}", SHOWN_IMAGES + 7);
    let requested = VecDeque::from([
        tail_a.clone(),
        "img-gone".to_owned(),
        "img-2".to_owned(),
        tail_b.clone(),
    ]);
    let kept = attachments::kept_images(&held, &requested);
    assert_eq!(&kept[..3], &[tail_b.as_str(), "img-2", tail_a.as_str()]);
    // img-2 was requested and is also in the newest SHOWN_IMAGES; it must appear only once.
    assert_eq!(kept.iter().filter(|id| id.as_str() == "img-2").count(), 1);
    assert!(kept.iter().all(|id| id != "img-gone"));
    assert_eq!(kept.len(), SHOWN_IMAGES + 2);
}
