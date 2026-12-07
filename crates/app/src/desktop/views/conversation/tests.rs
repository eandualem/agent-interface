//! Unit tests for the conversation component.

use super::*;
use agent_interface_roster::conversations::Body;

#[test]
fn only_long_messages_of_your_own_are_folded() {
    assert_eq!(folded("short\n\nstill short\n"), None);
    let lines = "line\n".repeat(OWN_LINES + 2);
    assert_eq!(
        folded(&lines),
        Some(format!("{}…", "line\n".repeat(OWN_LINES).trim_end()))
    );
    let long = "é".repeat(OWN_LINES * OWN_LINE_CHARS + 1);
    assert_eq!(
        folded(&long),
        Some(format!("{}…", "é".repeat(OWN_LINES * OWN_LINE_CHARS)))
    );
}

#[test]
fn interaction_recipient_follows_focused_identity_in_either_direction() {
    let candidates = vec!["sender renamed".into(), "receiver renamed".into()];
    let roles = HashMap::from([
        (
            "sender renamed".into(),
            ("sender-id".into(), "sent it".into()),
        ),
        (
            "receiver renamed".into(),
            ("receiver-id".into(), "received it".into()),
        ),
    ]);
    assert_eq!(
        interaction_recipient(&candidates, &roles, "sender-id"),
        Some("sender renamed".into())
    );
    assert_eq!(
        interaction_recipient(&candidates, &roles, "receiver-id"),
        Some("receiver renamed".into())
    );
    assert_eq!(
        interaction_recipient(&candidates, &roles, "unavailable-id"),
        None
    );
    assert_eq!(
        interaction_recipient(&candidates[..1], &roles, "unavailable-id"),
        Some("sender renamed".into())
    );
    assert_eq!(interaction_recipient(&[], &roles, "receiver-id"), None);
}

#[test]
fn failed_read_receipts_wait_for_the_poll_interval_despite_repaints() {
    let attempt = std::time::Instant::now();
    assert!(read_marker_due(None, attempt));
    for frame in 0..300 {
        assert!(!read_marker_due(
            Some(attempt),
            attempt + Duration::from_millis(frame * 16),
        ));
    }
    assert!(read_marker_due(
        Some(attempt),
        attempt + Duration::from_secs(5)
    ));
}

#[test]
fn arrivals_are_unread_until_the_scrolled_view_reaches_them() {
    // A 300px panel is following a 900px thread. Another 100px reply
    // arrives: the old offset must not qualify for a read receipt.
    assert!(at_latest(px(300.), px(-600.), px(600.)));
    assert!(!at_latest(px(300.), px(-600.), px(700.)));
    assert!(at_latest(px(300.), px(-700.), px(700.)));
    // A reader back in history, and a panel not yet laid out, cannot
    // acknowledge the newest entry. Short threads need no scrolling.
    assert!(!at_latest(px(300.), px(-200.), px(700.)));
    assert!(!at_latest(px(0.), px(0.), px(0.)));
    assert!(at_latest(px(300.), px(0.), px(0.)));
}

#[test]
fn a_failed_first_read_leaves_a_waiting_message_unsent() {
    // A 404 that isn't the service's not_found is an error: nothing is
    // sent, and the message is not rerouted one-way.
    let error = stored::Error::Unavailable;
    assert_eq!(
        waiting_send(None, Some(error)),
        Waiting::NotSent(format!("{} Nothing was sent.", error.message()))
    );
    // Only a record Backbone keeps no conversation for goes one-way.
    assert_eq!(waiting_send(Some(false), None), Waiting::Route);
    assert_eq!(waiting_send(Some(true), None), Waiting::Post);
}

#[test]
fn stored_times_read_as_seconds_since_the_epoch() {
    assert_eq!(epoch("1970-01-01T00:01:00.5Z"), Some(60.5));
    assert_eq!(epoch("2026-10-27T14:41:03+02:00"), Some(1_793_104_863.0));
    assert_eq!(epoch("yesterday"), None);
}

fn with_image(delivery: Delivery) -> Message {
    let mut png = Vec::new();
    image::DynamicImage::new_rgba8(2, 2)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let picked = images::load(images::Source::Bytes(png)).unwrap();
    Message {
        request_id: "first".into(),
        via: Some(Via::Stored),
        recipient: None,
        text: "See this".into(),
        anchor: None,
        stored_anchor: None,
        images: vec![images::Picked {
            uploaded: Some("kept".into()),
            ..picked
        }],
        at: 0.0,
        delivery,
    }
}

#[test]
fn send_waits_for_images_being_read_or_going_up() {
    assert_eq!(images_busy(1, false), Some("Adding images…"));
    assert_eq!(images_busy(0, true), Some("Sending images…"));
    assert_eq!(images_busy(0, false), None);
}

#[test]
fn every_view_of_a_conversation_waits_for_its_images() {
    use crate::roster::content::tests::provider;

    let (_dir, connection, _server) = provider("a", Vec::new());
    let origin = connection.identity().clone();
    let client = |id: &str| {
        stored::Client::new(connection.clone(), &origin, Kind::Document, id.into()).unwrap()
    };
    // Two views of one revision's conversation name the same thread.
    let (one, other, elsewhere) = (
        client("d").thread(),
        client("d").thread(),
        client("e").thread(),
    );
    let mut sends = ImageSends::default();
    sends.begin(one.clone());
    sends.begin(one.clone());
    assert!(sends.busy(&other) && !sends.busy(&elsewhere));
    sends.end(&one);
    assert!(sends.busy(&other));
    sends.end(&one);
    assert!(!sends.busy(&other));
}

#[test]
fn an_image_backbone_lost_goes_up_again_under_a_new_request() {
    let mut message = with_image(Delivery::NotSent("lost".into()));
    upload_again(&mut message);
    assert_eq!(message.images[0].uploaded, None);
    assert_ne!(message.request_id, "first");
    // Even after an unknown outcome: that refusal says nothing was stored.
    let mut message = with_image(Delivery::Unconfirmed("lost".into()));
    let delivery = refused(&mut message, "unknown_attachment", "gone".into(), true);
    assert_eq!(delivery, Delivery::NotSent("gone".into()));
    assert_eq!(message.images[0].uploaded, None);
    // Any other refusal after an unknown outcome stays unknown, same request.
    let mut message = with_image(Delivery::Unconfirmed("lost".into()));
    let delivery = refused(&mut message, "rate_limited", "later".into(), true);
    assert_eq!(delivery, Delivery::Unconfirmed("later".into()));
    assert_eq!(message.request_id, "first");
}

#[test]
fn a_thread_keeps_thumbnails_of_its_newest_images_and_those_asked_for() {
    let ids: Vec<String> = (0..60).map(|n| format!("i{n}")).collect();
    let held: Vec<&str> = ids.iter().rev().map(String::as_str).collect();
    let kept = kept_images(&held, &VecDeque::new());
    assert_eq!(kept.len(), SHOWN_IMAGES);
    assert_eq!(
        (kept[0].as_str(), kept[SHOWN_IMAGES - 1].as_str()),
        ("i59", "i12")
    );
    // Older images asked for come first, latest first; gone ones drop.
    let requested = VecDeque::from(["i0".to_owned(), "gone".to_owned(), "i3".to_owned()]);
    let kept = kept_images(&held, &requested);
    assert_eq!(&kept[..3], ["i3", "i0", "i59"]);
    assert_eq!(kept.len(), SHOWN_IMAGES + 2);
}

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
fn a_documents_panel_opens_as_it_was_left_in_every_revision() {
    let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
    let revision = |id: u64| {
        super::super::documents::item(agent_interface_roster::views::DocumentMetadata {
            id,
            document_id: "a".repeat(32),
            author_id: "b".repeat(32),
            author_name: "worker".into(),
            agent_name: None,
            title: "Title".into(),
            created_at: "2026-11-19T00:00:00Z".into(),
            content_bytes: 0,
            content_sha256: format!("{id:0>64}"),
            supersedes_id: None,
            superseded_by: None,
            summary: None,
            origin: None,
        })
    };
    let key = |item: ReportItem| {
        let (kind, id) = item.conversation().unwrap();
        assert_eq!(kind, Kind::Document);
        document_key(connection.identity(), &id)
    };
    let (first, newer) = (key(revision(1)), key(revision(2)));
    assert_eq!(first, newer);
    assert!(!panel_left_open(&newer));
    leave_panel(&first, true);
    assert!(panel_left_open(&newer));
    leave_panel(&newer, false);
    assert!(!panel_left_open(&first));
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
fn polling_keeps_the_thread_continuous() {
    let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
    let origin = connection.identity().clone();
    let mut stored = Stored {
        supported: Some(true),
        ..Stored::new(
            stored::Client::new(connection, &origin, Kind::Response, "1".into()).unwrap(),
            Kind::Response,
        )
    };
    let ids = |entries: &[stored::Entry]| entries.iter().map(|e| e.id).collect::<Vec<_>>();
    stored.receive(page(&[2, 3, 4], Some("before-2")));
    // The newest page moved on by one: entry 2 joins the earlier ones and
    // paging still continues from before it.
    stored.receive(page(&[3, 4, 5], Some("before-3")));
    assert_eq!(ids(&stored.earlier), [2]);
    assert_eq!(stored.earlier_cursor.as_deref(), Some("before-2"));
    // Nothing shared: entries in between may be missing, so start again.
    stored.receive(page(&[9, 10], Some("before-9")));
    assert!(stored.earlier.is_empty());
    assert_eq!(stored.earlier_cursor.as_deref(), Some("before-9"));
    assert_eq!(stored.entry_mut(10).map(|e| e.id), Some(10));
    // An entry a send added survives a poll read before it, and does not
    // stand in for continuity.
    stored
        .page
        .as_mut()
        .unwrap()
        .entries
        .push(page(&[11], None).entries.remove(0));
    stored.receive(page(&[9, 10], Some("before-9")));
    assert_eq!(ids(&stored.page.as_ref().unwrap().entries), [9, 10, 11]);
    // The read marker stops at what Backbone returned, not the sent entry.
    assert_eq!(stored.last(), Some(10));
    // More than 50 older messages awaiting delivery are checked in turns.
    stored.earlier = (1..=60)
        .map(|id| {
            serde_json::from_value(serde_json::json!({"id": id, "kind": "message",
                "created_at": "2026-10-27T14:00:00Z", "author": {"type": "owner"},
                "text": "hi", "delivery": "pending"}))
            .unwrap()
        })
        .collect();
    let first = stored.unsettled();
    let second = stored.unsettled();
    assert_eq!((first.len(), first[0], second[0]), (50, 1, 51));
    assert!(second.contains(&60));
    stored
        .page
        .as_mut()
        .unwrap()
        .entries
        .push(page(&[30], None).entries.remove(0));
    stored.receive(page(&[29, 30], Some("before-29")));
    assert_eq!(stored.earlier_cursor.as_deref(), Some("before-29"));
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
fn should_defer_mark_read_preserves_new_watermarks_and_suppresses_noops() {
    let now = std::time::Instant::now();
    let recent = now.checked_sub(Duration::from_secs(1));
    let expired = now.checked_sub(Duration::from_secs(10));

    // Closed or hidden never defers.
    assert!(!should_defer_mark_read(
        false,
        true,
        None,
        10,
        Some(10),
        None,
        None,
        None,
        now
    ));
    assert!(!should_defer_mark_read(
        true,
        false,
        None,
        10,
        Some(10),
        None,
        None,
        None,
        now
    ));

    // Newly painted higher ID ALWAYS defers even during cooldown or in-flight marking,
    // so the higher painted watermark is never lost.
    assert!(should_defer_mark_read(
        true,
        true,
        None,
        10,
        Some(10),
        Some(10),
        Some(10),
        recent,
        now
    ));
    assert!(should_defer_mark_read(
        true,
        true,
        Some(9),
        10,
        Some(10),
        Some(9),
        Some(9),
        recent,
        now
    ));

    // Already recorded watermark suppresses defer when throttled, acknowledged, or in flight.
    assert!(!should_defer_mark_read(
        true,
        true,
        Some(10),
        10,
        Some(10),
        Some(5),
        None,
        recent,
        now
    ));
    assert!(!should_defer_mark_read(
        true,
        true,
        Some(10),
        10,
        Some(10),
        Some(10),
        None,
        expired,
        now
    ));
    assert!(!should_defer_mark_read(
        true,
        true,
        Some(10),
        10,
        Some(10),
        Some(5),
        Some(10),
        expired,
        now
    ));

    // Already recorded watermark retries once cooldown expires and entry is still unacked and not in flight.
    assert!(should_defer_mark_read(
        true,
        true,
        Some(10),
        10,
        Some(10),
        Some(5),
        None,
        expired,
        now
    ));
}

#[test]
fn poll_interval_pauses_while_hidden_and_slows_when_closed() {
    // Hidden or inactive conversations pause polling completely until woken.
    assert_eq!(poll_interval(false, true, Some(true)), None);
    assert_eq!(poll_interval(false, false, Some(true)), None);
    assert_eq!(poll_interval(false, true, None), None);
    // Unsupported conversations never poll even when shown.
    assert_eq!(poll_interval(true, true, Some(false)), None);
    assert_eq!(poll_interval(true, false, Some(false)), None);
    // Shown + closed sleeps CLOSED_POLL (25s); shown + open sleeps OPEN_POLL (5s).
    assert_eq!(poll_interval(true, false, Some(true)), Some(CLOSED_POLL));
    assert_eq!(poll_interval(true, false, None), Some(CLOSED_POLL));
    assert_eq!(poll_interval(true, true, Some(true)), Some(OPEN_POLL));
    assert_eq!(poll_interval(true, true, None), Some(OPEN_POLL));
}

#[test]
fn duplicate_failed_stored_entries_get_distinct_spinner_ids_for_same_logical_id() {
    let mut seen = HashMap::new();
    let next = |seen: &mut HashMap<u64, usize>, id: u64| {
        let count = seen.entry(id).or_insert(0);
        let occ = *count;
        *count += 1;
        stored_spinner_id(id, occ)
    };
    let first = next(&mut seen, 42);
    let duplicate = next(&mut seen, 42);
    let third = next(&mut seen, 42);
    let other = next(&mut seen, 99);
    assert_eq!(first, SharedString::from("sending-stored-42"));
    assert_eq!(duplicate, SharedString::from("sending-stored-42-1"));
    assert_eq!(third, SharedString::from("sending-stored-42-2"));
    assert_eq!(other, SharedString::from("sending-stored-99"));
    assert_ne!(first, duplicate);
    assert_ne!(duplicate, third);
}

#[test]
fn in_flight_refresh_replays_immediately_on_reveal_including_closed_and_rapid_hide() {
    // Drives the in-flight overlap state transitions synchronously without
    // spawning background worker threads.
    let (_dir, connection) = crate::roster::content::tests::provider_joined("a");

    let origin = connection.identity().clone();
    let mut stored = Stored {
        supported: Some(true),
        ..Stored::new(
            stored::Client::new(connection, &origin, Kind::Response, "1".into()).unwrap(),
            Kind::Response,
        )
    };

    // 1. Start read #1 while shown (even when the panel is closed — 25s cadence).
    assert_eq!(
        poll_interval(true, false, stored.supported),
        Some(CLOSED_POLL)
    );
    assert!(stored.begin_refresh());

    // Hide the pane while read #1 is in flight, then reveal before read #1 lands.
    assert_eq!(poll_interval(false, false, stored.supported), None);
    // Reveal calls refresh() while reading == true -> queues pending_refresh instead of dropping it!
    assert!(!stored.begin_refresh());
    assert!(stored.pending_refresh);

    // Delayed response #1 lands while still shown: finish_refresh MUST request immediate replacement!
    stored.receive(page(&[1], None));
    assert!(stored.finish_refresh(true));
    assert!(!stored.reading);
    assert!(!stored.pending_refresh);

    // 2. Replacement read #2 launches immediately without waiting CLOSED_POLL (25s).
    assert!(stored.begin_refresh());

    // Rapid hide -> show -> hide while read #2 is in flight: pending_refresh is queued
    // during the brief reveal, then discarded on completion because the pane is hidden again.
    assert!(!stored.begin_refresh());
    assert!(stored.pending_refresh);
    stored.receive(page(&[1, 2], None));
    assert_eq!(stored.fetched, [1, 2]);
    assert!(!stored.finish_refresh(false));
    assert!(!stored.pending_refresh);

    // 3. A single idle refresh while shown completes without queuing a replay.
    assert!(stored.begin_refresh());
    assert!(stored.reading);
    assert!(!stored.pending_refresh);
    assert!(!stored.finish_refresh(true));
    assert!(!stored.reading);
    assert!(!stored.pending_refresh);
}

#[test]
fn next_poll_wait_sleeps_only_remaining_time_after_off_cycle_read() {
    // Closed conversation (25s cadence) with an off-cycle read 10s ago sleeps only
    // the remaining 15s instead of another full 25s.
    assert_eq!(
        next_poll_wait(CLOSED_POLL, Some(Duration::from_secs(10))),
        Duration::from_secs(15)
    );
    // Replay read 2s before the next tick sleeps only 2s until the 25s mark.
    assert_eq!(
        next_poll_wait(CLOSED_POLL, Some(Duration::from_secs(23))),
        Duration::from_secs(2)
    );
    // Once due or overdue (or before any read), sleep a full cadence (never zero-spin).
    assert_eq!(next_poll_wait(CLOSED_POLL, Some(CLOSED_POLL)), CLOSED_POLL);
    assert_eq!(
        next_poll_wait(CLOSED_POLL, Some(CLOSED_POLL + Duration::from_secs(5))),
        CLOSED_POLL
    );
    assert_eq!(next_poll_wait(CLOSED_POLL, None), CLOSED_POLL);
    assert_eq!(
        next_poll_wait(OPEN_POLL, Some(Duration::from_secs(3))),
        Duration::from_secs(2)
    );
}
