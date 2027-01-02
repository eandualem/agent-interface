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
fn expired_images_restored_after_a_restart_are_dropped_not_sent_again() {
    let mut message = Message::local(
        "refused".into(),
        Some(Via::Stored),
        "See the picture".into(),
        None,
        0.0,
        Delivery::Sending,
    );
    message.restored_attachments = vec!["att-1".into()];
    message.uploaded_image_labels = vec!["shot.png".into()];
    let delivery = refused(&mut message, "unknown_attachment", "Expired.".into(), false);
    assert_eq!(delivery, Delivery::NotSent("Expired.".into()));
    assert!(message.restored_attachments.is_empty());
    assert_eq!(message.dropped_images, ["shot.png"]);
    assert_ne!(message.request_id, "refused");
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
            reply(1, 409, json!({"detail": {"code": "home_moved"}})),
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
        let outstanding = match states.get(&entry) {
            Some(Redelivery::Unconfirmed { request, .. }) => Some(request.clone()),
            _ => None,
        };
        let (id, previously_unconfirmed) =
            Redelivery::begin(states, entry, outstanding.clone()).unwrap();
        assert!(Redelivery::begin(states, entry, outstanding).is_none());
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
    let moved = agent_interface_roster::profiles::Error::HomeMoved.home_repeated();
    assert!(
        matches!(&states[&1], Redelivery::Unconfirmed { refusal, .. } if refusal.as_deref() == moved)
    );
    assert_eq!(attempt(&mut states, 1), original);
    assert!(matches!(states[&1], Redelivery::Note(_)));
    assert_ne!(attempt(&mut states, 1).0, original.0);
    assert!(matches!(states[&1], Redelivery::Queued(_)));
    server.join().unwrap();
}

#[test]
fn a_redelivery_settled_in_another_pane_is_not_repeated() {
    let stale = || {
        let state = Redelivery::Unconfirmed {
            request: "first".into(),
            since: std::time::Instant::now(),
            refusal: None,
        };
        HashMap::from([(1, state)])
    };
    // Another pane settled this pane's request, then lost the reply to a newer one.
    let newer = Redelivery::begin(&mut stale(), 1, Some("second".into()));
    assert_eq!(newer, Some(("second".into(), true)));
    // Or every request so far is settled.
    let (request, uncertain) = Redelivery::begin(&mut stale(), 1, None).unwrap();
    assert_ne!(request, "first");
    assert!(!uncertain);
}

#[test]
fn panes_share_a_redelivery_until_it_is_settled() {
    let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
    let origin = connection.identity().clone();
    let client = stored::Client::new(connection, &origin, Kind::Response, "1".into()).unwrap();
    let mut pane = Stored::new(client, Kind::Response);
    let key = pane.entry_key(1);
    let note = Redelivery::Note("Try again later.".into());
    let unconfirmed = |refusal: Option<&str>| Redelivery::Unconfirmed {
        request: "first".into(),
        since: std::time::Instant::now(),
        refusal: refusal.map(Into::into),
    };
    let open = || REDELIVERIES.with_borrow(|requests| requests.contains_key(&key));

    // Core refused every attempt, so nothing is left to repeat.
    open_redelivery(&key, "first");
    open_redelivery(&key, "first");
    close_redelivery(&key, "first", false, &note);
    assert!(open(), "the other pane has no answer yet");
    close_redelivery(&key, "first", true, &unconfirmed(Some("Try again later.")));
    assert!(!open());

    // The other pane's reply was lost, so its request is repeated.
    open_redelivery(&key, "first");
    open_redelivery(&key, "first");
    close_redelivery(&key, "first", false, &note);
    close_redelivery(&key, "first", true, &unconfirmed(None));
    open_redelivery(&key, "first");
    close_redelivery(&key, "first", true, &unconfirmed(Some("Try again later.")));
    assert!(open());

    // That pane closes. A pane with only the refusal sees the entry recover.
    let show = |pane: &mut Stored, delivery: &str| {
        let mut shown = page(&[], None);
        shown.entries = vec![
            serde_json::from_value(serde_json::json!({
                "id": 1,
                "kind": "message",
                "created_at": "2026-10-27T14:00:00Z",
                "author": {"type": "owner"},
                "text": "Again",
                "delivery": delivery,
            }))
            .unwrap(),
        ];
        pane.page = Some(shown);
    };
    let before = std::time::Instant::now() - Duration::from_secs(10);
    let after = std::time::Instant::now() + Duration::from_secs(10);
    pane.redelivery.insert(1, note);
    show(&mut pane, "failed");
    pane.settle(after, &[1]);
    assert!(open());
    show(&mut pane, "pending");
    pane.settle(before, &[1]);
    assert!(open(), "read before the retry was sent");
    pane.settle(after, &[1]);
    assert!(!open());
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
    let mut expected = vec![tail_b, "img-2".to_owned(), tail_a, "img-1".to_owned()];
    expected.extend((3..=SHOWN_IMAGES).map(|i| format!("img-{i}")));
    assert_eq!(kept, expected);
}

mod view_tests {
    use super::*;
    use crate::desktop::views::{
        Data, Section, ViewEvent,
        test_core::{
            BoundViewHarness, FakeCore, FakeReply, TEST_TIMEOUT, close_window, draw_window,
            drive_until_request, open_window, wait_until,
        },
    };
    use gpui::{VisualTestContext, WindowHandle};
    use serde_json::{Value, json};

    const DOC_ID: &str = "019a7b2c5d107c3e9a412f6b8c0d1e23";

    fn conversation_page(
        entries: Vec<Value>,
        read_through: Option<u64>,
        older: Option<&str>,
    ) -> Value {
        let total = entries.len();
        json!({
            "kind": "document",
            "artifact_id": DOC_ID,
            "responsible": {
                "agent_id": "019a7b201f007a528b136c4d2e9f0a17",
                "name": "builder",
                "status": "active",
                "responsible": true
            },
            "participants": [{
                "agent_id": "019a7b201f007a528b136c4d2e9f0a17",
                "name": "builder",
                "status": "active",
                "responsible": true
            }],
            "total": total,
            "unread": if read_through.is_some() { 0 } else { total },
            "read_through": read_through,
            "entries": entries,
            "older": older,
            "newer": null
        })
    }

    fn entry_json(id: u64, author_owner: bool, text: &str, delivery: Option<&str>) -> Value {
        let author = if author_owner {
            json!({ "type": "owner" })
        } else {
            json!({
                "type": "agent",
                "agent_id": "019a7b201f007a528b136c4d2e9f0a17",
                "name": "builder"
            })
        };
        let mut val = json!({
            "id": id,
            "kind": "message",
            "created_at": "2026-11-10T10:00:00Z",
            "author": author,
            "text": text
        });
        if let Some(delivery) = delivery {
            val["delivery"] = json!(delivery);
        }
        val
    }

    struct ConvHarness {
        core: FakeCore,
        window: WindowHandle<Conversation>,
        visual: VisualTestContext,
    }

    impl ConvHarness {
        fn open(label: &str, setup: impl FnOnce(&FakeCore), cx: &mut gpui::TestAppContext) -> Self {
            let core = FakeCore::start(label);
            setup(&core);
            let connection = core.connection();
            let visible = Rc::new(Cell::new(true));
            let (window, mut visual) = open_window(cx, move |window, cx| {
                let mut conv = Conversation::about_reference(
                    ReferenceTarget {
                        connection,
                        kind: Kind::Document,
                        id: DOC_ID.into(),
                    },
                    visible,
                    window,
                    cx,
                );
                conv.set_active(true, cx);
                conv
            });
            wait_until(&mut visual, window, TEST_TIMEOUT, |c, _| {
                c.stored.as_ref().is_some_and(|s| s.page.is_some())
            });
            draw_window(&mut visual);
            Self {
                core,
                window,
                visual,
            }
        }

        fn finish(mut self) {
            let _ = self.window.update(&mut self.visual, |c, _, cx| {
                c.visible.set(false);
                c.set_active(false, cx);
            });
            close_window(&mut self.visual, self.window);
            self.visual.run_until_parked();
            drop(self.core);
        }
    }

    fn tiny_png_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer
            .write_image_data(&[255u8; 2 * 2 * 4])
            .expect("png pixels");
        drop(writer);
        out
    }

    #[gpui::test]
    fn opening_stored_conversation_posts_read_through_marker(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let read_path = format!("{base}/read");
        let expected_read_path = read_path.clone();
        let initial = conversation_page(
            vec![
                entry_json(10, false, "First reply", None),
                entry_json(11, false, "Second reply", None),
            ],
            Some(10),
            None,
        );

        let mut harness = ConvHarness::open(
            "conv-read-through",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
                core.route(
                    "POST",
                    &read_path,
                    FakeReply::ok(json!({ "read_through": 11, "unread": 0, "total": 2 })),
                );
            },
            cx,
        );
        // Drawing the open thread defers mark_read(11) -> POST .../read.
        let req = drive_until_request(
            &harness.core,
            &mut harness.visual,
            0,
            "POST",
            &expected_read_path,
            TEST_TIMEOUT,
        );
        let body: Value = serde_json::from_slice(&req.body).expect("read body");
        assert_eq!(body, json!({ "read_through": 11 }));

        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.stored
                .as_ref()
                .and_then(|s| s.page.as_ref())
                .is_some_and(|p| p.read_through == Some(11) && p.unread == 0)
        });
        harness.finish();
    }

    #[gpui::test]
    fn opening_on_unread_replies_shows_where_they_begin(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let read_path = format!("{base}/read");
        let reply: String = (1..=120)
            .map(|line| format!("Line {line} of a long reply.\n\n"))
            .collect();
        let initial = conversation_page(
            vec![
                entry_json(10, true, "What changed?", Some("delivered")),
                entry_json(11, false, &reply, None),
            ],
            Some(10),
            None,
        );
        let mut harness = ConvHarness::open(
            "conv-reveal-new",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
                core.route(
                    "POST",
                    &read_path,
                    FakeReply::ok(json!({ "read_through": 11, "unread": 0, "total": 2 })),
                );
            },
            cx,
        );
        draw_window(&mut harness.visual);
        harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                let most = c.thread.list.max_offset_for_scrollbar().y;
                assert!(most > gpui::px(0.), "the reply fits the thread");
                assert!(
                    !c.thread.at_foot(),
                    "the thread opened at its foot, past where the unread begin"
                );
                assert!(!c.reveal_new);
            })
            .unwrap();
        harness.finish();
    }

    #[gpui::test]
    fn a_reply_read_after_reopening_shows_where_it_begins(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let read_path = format!("{base}/read");
        let reply: String = (1..=120)
            .map(|line| format!("Line {line} of a long reply.\n\n"))
            .collect();
        let read = vec![
            entry_json(9, true, "What changed?", Some("delivered")),
            entry_json(10, false, "Nothing yet.", None),
        ];
        let mut later = read.clone();
        later.push(entry_json(11, false, &reply, None));
        let (read, later) = (
            conversation_page(read, Some(10), None),
            conversation_page(later, Some(10), None),
        );
        let (get, post) = (path.clone(), read_path.clone());
        let mut harness = ConvHarness::open(
            "conv-reveal-late",
            move |core| {
                core.route("GET", &get, FakeReply::ok(read));
                core.route(
                    "POST",
                    &post,
                    FakeReply::ok(json!({ "read_through": 11, "unread": 0, "total": 3 })),
                );
            },
            cx,
        );
        // Put away, then opened again; the read bringing #11 has not landed.
        harness
            .window
            .update(&mut harness.visual, |c, window, cx| {
                assert!(c.open);
                c.toggle(window, cx);
            })
            .unwrap();
        harness.core.enqueue("GET", &path, FakeReply::ok(later));
        // The update that reopens it draws it, from what it had. A test runs
        // background work on its own thread, so its read waits for the next
        // run of the executor, which this check does not do.
        harness
            .window
            .update(&mut harness.visual, |c, window, cx| c.toggle(window, cx))
            .unwrap();
        harness
            .window
            .read_with(&harness.visual, |c, _| {
                assert!(
                    c.thread.list.viewport_bounds().size.height > gpui::px(0.),
                    "the reopened chat was not drawn"
                );
                let stored = c.stored.as_ref().unwrap();
                assert!(stored.reading, "its read is not under way");
                assert!(
                    stored
                        .page
                        .as_ref()
                        .is_some_and(|p| p.entries.iter().all(|entry| entry.id != 11)),
                    "#11 landed before the reopened chat was drawn"
                );
                assert!(c.reveal_new, "drawn from what it had, it stopped looking");
            })
            .unwrap();
        let since = harness.core.request_cursor();
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.stored
                .as_ref()
                .and_then(|s| s.page.as_ref())
                .is_some_and(|p| p.entries.iter().any(|entry| entry.id == 11))
        });
        draw_window(&mut harness.visual);
        harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                let most = c.thread.list.max_offset_for_scrollbar().y;
                assert!(most > gpui::px(0.), "the reply fits the thread");
                assert!(
                    !c.thread.at_foot(),
                    "the thread followed its foot past where #11 begins"
                );
                assert!(!c.reveal_new);
            })
            .unwrap();
        assert!(
            harness.core.requests()[since..]
                .iter()
                .all(|request| request.path != read_path),
            "#11 was marked read before its end was reached"
        );
        harness.finish();
    }

    #[gpui::test]
    fn a_chat_stays_without_an_error_while_the_home_moves(cx: &mut gpui::TestAppContext) {
        let path = format!("/api/conversations/document/{DOC_ID}?limit=50");
        let entries = vec![entry_json(10, true, "What changed?", Some("delivered"))];
        let page = conversation_page(entries, Some(10), None);
        let mut harness = ConvHarness::open(
            "conv-home-moves",
            |core| core.route("GET", &path, FakeReply::ok(page)),
            cx,
        );
        harness.core.set_away(true);
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| c.refresh(cx))
            .unwrap();
        // Kept, so that it is soon read again.
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.read_error.is_some_and(|error| error.home_is_away())
        });
        harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                assert_eq!(c.failed_read(), None);
                assert!(c.stored.as_ref().unwrap().page.is_some());
            })
            .unwrap();
        harness.finish();
    }

    /// One refusal says that the home is away: no image is taken for unreadable, none
    /// is asked for at each draw, and all come with the next messages read.
    #[gpui::test]
    fn images_wait_while_the_home_moves(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let mut entry = entry_json(10, true, "Look at these", Some("delivered"));
        let image =
            |id: &str| json!({ "attachment_id": id, "media_type": "image/png", "bytes": 70 });
        entry["attachments"] = json!([image("att-1"), image("att-2")]);
        let page = conversation_page(vec![entry], Some(10), None);
        let images = format!("{base}/attachments/");
        let mut harness = ConvHarness::open(
            "conv-images-move",
            |core| {
                core.route("GET", &format!("{base}?limit=50"), FakeReply::ok(page));
                let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
                core.route_prefix("GET", &images, moving);
            },
            cx,
        );
        let asked = |core: &FakeCore| {
            let requests = core.requests();
            let images = requests.iter().filter(|one| one.path.starts_with(&images));
            images.count()
        };
        let core = &harness.core;
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            asked(core) > 0 && !c.reading_image
        });
        for _ in 0..3 {
            harness
                .window
                .update(&mut harness.visual, |_, _, cx| cx.notify())
                .unwrap();
            harness.visual.run_until_parked();
        }
        assert_eq!(asked(&harness.core), 1);
        harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                assert!(c.shown_images.is_empty());
            })
            .unwrap();

        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(16, 9)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = FakeReply::bytes(png.into_inner());
        harness.core.route_prefix("GET", &images, png);
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| c.refresh(cx))
            .unwrap();
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            let ready = |shown: &images::Shown| matches!(shown, images::Shown::Ready(_));
            c.shown_images.len() == 2 && c.shown_images.values().all(ready)
        });
        harness.finish();
    }

    #[gpui::test]
    fn a_reply_read_after_a_failed_read_shows_where_it_begins(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let read_path = format!("{base}/read");
        let reply: String = (1..=120)
            .map(|line| format!("Line {line} of a long reply.\n\n"))
            .collect();
        let unread = conversation_page(
            vec![
                entry_json(10, true, "What changed?", Some("delivered")),
                entry_json(11, false, &reply, None),
            ],
            Some(10),
            None,
        );
        let core = FakeCore::start("conv-reveal-after-error");
        core.route("GET", &path, FakeReply::raw(503, "{}"));
        core.route(
            "POST",
            &read_path,
            FakeReply::ok(json!({ "read_through": 11, "unread": 0, "total": 2 })),
        );
        let connection = core.connection();
        let (window, mut visual) = open_window(cx, move |window, cx| {
            let mut conv = Conversation::about_reference(
                ReferenceTarget {
                    connection,
                    kind: Kind::Document,
                    id: DOC_ID.into(),
                },
                Rc::new(Cell::new(true)),
                window,
                cx,
            );
            conv.set_active(true, cx);
            conv
        });
        // Opened with no page kept, and Core does not answer.
        wait_until(&mut visual, window, TEST_TIMEOUT, |c, _| {
            c.read_error.is_some() && c.stored.as_ref().is_some_and(|s| !s.reading)
        });
        draw_window(&mut visual);
        let mut harness = ConvHarness {
            core,
            window,
            visual,
        };
        harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                assert!(c.reveal_new, "a failed read stopped it looking");
            })
            .unwrap();
        // Try again brings a long reply past what was read.
        harness.core.route("GET", &path, FakeReply::ok(unread));
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| c.retry_refresh(cx))
            .unwrap();
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.stored
                .as_ref()
                .and_then(|s| s.page.as_ref())
                .is_some_and(|p| p.entries.iter().any(|entry| entry.id == 11))
        });
        draw_window(&mut harness.visual);
        harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                let most = c.thread.list.max_offset_for_scrollbar().y;
                assert!(most > gpui::px(0.), "the reply fits the thread");
                assert!(
                    !c.thread.at_foot(),
                    "the thread opened at its foot, past where #11 begins"
                );
                assert!(!c.reveal_new);
            })
            .unwrap();
        harness.finish();
    }

    const NEWS: &str = "/api/stream?kinds=conversations.changed,resync";

    #[gpui::test]
    fn a_change_core_announces_is_read_at_once(cx: &mut gpui::TestAppContext) {
        let path = format!("/api/conversations/document/{DOC_ID}?limit=50");
        let first = vec![entry_json(10, false, "Working on it.", None)];
        let mut second = first.clone();
        second.push(entry_json(11, false, "Done.", None));
        let mut harness = ConvHarness::open(
            "conv-news",
            |core| {
                core.enable_peer_stream();
                core.route(
                    "POST",
                    &format!("/api/conversations/document/{DOC_ID}/read"),
                    FakeReply::ok(json!({ "read_through": 11, "unread": 0, "total": 2 })),
                );
                core.route(
                    "GET",
                    &path,
                    FakeReply::ok(conversation_page(first.clone(), Some(10), None)),
                );
            },
            cx,
        );
        let interval =
            |c: &Conversation, cx: &gpui::App| c.poll_interval(cx).expect("shown and supported");
        let entries = |c: &Conversation| c.stored.as_ref().map_or(0, |s| s.entries().count());
        // The stream opens and has it read once more.
        wait_until(
            &mut harness.visual,
            harness.window,
            TEST_TIMEOUT,
            |c, cx| {
                c.news
                    .as_ref()
                    .is_some_and(|(news, _)| news.read(cx).opened())
                    && !c.stored.as_ref().unwrap().reading
            },
        );
        harness
            .window
            .read_with(&harness.visual, |c, cx| {
                assert_eq!(interval(c, cx), OPEN_POLL, "this Core promised nothing");
            })
            .unwrap();

        // Another conversation's change reads nothing, but shows that this
        // Core announces them.
        let since = harness.core.request_cursor();
        let changed = |id: &str| json!({"kind": "document", "artifact_id": id});
        harness.core.push_event_on(
            NEWS,
            "conversations.changed",
            &changed("019a7b2c5d107c3e9a412f6b8c0d1e99"),
        );
        wait_until(
            &mut harness.visual,
            harness.window,
            TEST_TIMEOUT,
            |c, cx| interval(c, cx) == CLOSED_POLL,
        );
        let reads = |core: &FakeCore| {
            core.requests()[since..]
                .iter()
                .filter(|request| request.path == path)
                .count()
        };
        assert_eq!(reads(&harness.core), 0);

        // The clock of a test stands still, so no poll brings the reply.
        harness.core.route(
            "GET",
            &path,
            FakeReply::ok(conversation_page(second, Some(10), None)),
        );
        harness
            .core
            .push_event_on(NEWS, "conversations.changed", &changed(DOC_ID));
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            entries(c) == 2
        });
        assert_eq!(reads(&harness.core), 1);
        let paced = |harness: &mut ConvHarness, pace: Duration| {
            draw_window(&mut harness.visual);
            wait_until(
                &mut harness.visual,
                harness.window,
                TEST_TIMEOUT,
                |c, cx| interval(c, cx) == pace && c.pace == Some(pace),
            );
        };
        // The timer set before stands still with the clock: set it anew.
        let calm = |harness: &mut ConvHarness| {
            draw_window(&mut harness.visual);
            wait_until(
                &mut harness.visual,
                harness.window,
                TEST_TIMEOUT,
                |c, cx| interval(c, cx) == CLOSED_POLL,
            );
            harness
                .window
                .update(&mut harness.visual, |c, _, cx| c.start_polling(cx))
                .unwrap();
            paced(harness, CLOSED_POLL);
        };
        calm(&mut harness);

        // Seen too soon after the last marker, a reply is marked by the timer.
        let third = |read| {
            let mut entries = first.clone();
            entries.push(entry_json(12, false, "One more thing.", None));
            FakeReply::ok(conversation_page(entries, Some(read), None))
        };
        harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                let later = std::time::Instant::now() + Duration::from_secs(600);
                c.stored.as_mut().unwrap().mark_at = Some(later);
            })
            .unwrap();
        harness.core.route("GET", &path, third(11));
        harness
            .core
            .push_event_on(NEWS, "conversations.changed", &changed(DOC_ID));
        paced(&mut harness, OPEN_POLL);
        harness.core.route("GET", &path, third(12));
        harness
            .core
            .push_event_on(NEWS, "conversations.changed", &changed(DOC_ID));
        calm(&mut harness);

        // An older message that could not be read is soon tried again.
        let older = format!("{path}&entries=5");
        harness.core.route("GET", &older, FakeReply::raw(500, "{}"));
        harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                let pending = entry_json(5, true, "Any news?", Some("pending"));
                c.stored.as_mut().unwrap().earlier = vec![serde_json::from_value(pending).unwrap()];
            })
            .unwrap();
        harness
            .core
            .push_event_on(NEWS, "conversations.changed", &changed(DOC_ID));
        paced(&mut harness, OPEN_POLL);
        let settled = entry_json(5, true, "Any news?", Some("delivered"));
        harness.core.route(
            "GET",
            &older,
            FakeReply::ok(conversation_page(vec![settled], Some(12), None)),
        );
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.refresh(cx);
            })
            .unwrap();
        calm(&mut harness);

        harness.core.end_streams(NEWS);
        paced(&mut harness, OPEN_POLL);
        harness.finish();
    }

    #[test]
    fn a_shown_conversation_is_read_less_often_while_changes_are_announced() {
        assert_eq!(poll_interval(true, true, None, false), Some(OPEN_POLL));
        assert_eq!(poll_interval(true, true, None, true), Some(CLOSED_POLL));
        assert_eq!(poll_interval(true, false, None, true), Some(CLOSED_POLL));
        assert_eq!(poll_interval(true, true, Some(false), true), None);
        assert_eq!(poll_interval(false, true, Some(true), true), None);
    }

    // `debug_bounds` is recorded only with debug assertions.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_reply_shows_the_cells_its_revision_changed(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let read_path = format!("{base}/read");
        let mut reply = entry_json(3, false, "Done, see rev 2.", None);
        reply["resulting_revision_id"] = json!("2");
        let initial = conversation_page(
            vec![
                entry_json(1, true, "Could the totals add up?", Some("delivered")),
                json!({
                    "id": 2,
                    "kind": "revision",
                    "created_at": "2026-11-10T10:00:00Z",
                    "author": {
                        "type": "agent",
                        "agent_id": "019a7b201f007a528b136c4d2e9f0a17",
                        "name": "builder"
                    },
                    "revision": {
                        "revision_id": "2",
                        "label": "rev 2",
                        "changed": [{
                            "label": "Runs!B3",
                            "sheet": { "tab_id": "tab-1", "row_ids": ["row-3"], "column_ids": ["col-2"] }
                        }]
                    }
                }),
                reply,
            ],
            Some(3),
            None,
        );
        let mut harness = ConvHarness::open(
            "conv-changed-chips",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
                core.route(
                    "POST",
                    &read_path,
                    FakeReply::ok(json!({ "read_through": 3, "unread": 0, "total": 3 })),
                );
            },
            cx,
        );
        let shown = Rc::new(RefCell::new(None));
        let into = Rc::clone(&shown);
        harness
            .window
            .update(&mut harness.visual, |_, _, cx| {
                let this = cx.entity();
                cx.subscribe(&this, move |_, _, event: &ConversationEvent, _| {
                    if let ConversationEvent::Show(anchor) = event {
                        *into.borrow_mut() = Some(anchor.clone());
                    }
                })
                .detach();
            })
            .unwrap();
        // Opened from a link there is no workbook to show them in.
        draw_window(&mut harness.visual);
        let chip = harness.visual.debug_bounds("conversation-changed");
        assert!(chip.is_none(), "a button that does nothing");
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.shows_places = true;
                cx.notify();
            })
            .unwrap();
        draw_window(&mut harness.visual);
        let chip = harness
            .visual
            .debug_bounds("conversation-changed")
            .expect("no Changed chip under the reply");
        harness
            .visual
            .simulate_click(chip.center(), gpui::Modifiers::none());
        harness.visual.run_until_parked();
        let anchor = shown.borrow_mut().take().expect("the chip showed nothing");
        assert_eq!(anchor.revision_id.as_deref(), Some("2"));
        assert_eq!(anchor.label.as_deref(), Some("Runs!B3"));
        let cells = anchor.sheet.expect("the chip showed no cells");
        assert_eq!(
            (cells.tab_id.as_str(), cells.row_ids, cells.column_ids),
            ("tab-1", vec!["row-3".to_owned()], vec!["col-2".to_owned()])
        );
        harness.finish();
    }

    #[gpui::test]
    fn closing_from_inside_with_nowhere_to_return_gives_the_keys_back(
        cx: &mut gpui::TestAppContext,
    ) {
        let path = format!("/api/conversations/document/{DOC_ID}?limit=50");
        let mut harness = ConvHarness::open(
            "conv-close-give-back",
            move |core| {
                core.route(
                    "GET",
                    &path,
                    FakeReply::ok(conversation_page(vec![], None, None)),
                );
            },
            cx,
        );
        let given = Rc::new(Cell::new(false));
        let seen = given.clone();
        harness.visual.update(|_, cx| {
            cx.on_action(move |_: &crate::desktop::GiveKeysBack, _| seen.set(true));
        });
        harness
            .window
            .update(&mut harness.visual, |c, window, cx| {
                // Opened without a toggle, then typed into.
                assert!(c.open && c.return_focus.is_none());
                let field = c.field.read(cx).focus.clone();
                window.focus(&field, cx);
                c.toggle(window, cx);
            })
            .unwrap();
        harness.visual.run_until_parked();
        assert!(given.get(), "the window was left with no keys");
        harness.finish();
    }

    #[gpui::test]
    fn closing_from_the_readers_toolbar_leaves_the_keys_where_they_are(
        cx: &mut gpui::TestAppContext,
    ) {
        let path = format!("/api/conversations/document/{DOC_ID}?limit=50");
        let mut harness = ConvHarness::open(
            "conv-close-focus",
            move |core| {
                core.route(
                    "GET",
                    &path,
                    FakeReply::ok(conversation_page(vec![], None, None)),
                );
            },
            cx,
        );
        // Opened without a toggle, as a remembered Document panel is: there is
        // no focus to return to.
        let reader = harness.visual.update(|_, cx| cx.focus_handle());
        harness
            .window
            .update(&mut harness.visual, |c, window, cx| {
                assert!(c.open && c.return_focus.is_none());
                window.focus(&reader, cx);
                c.toggle(window, cx);
                assert!(!c.open);
                assert!(reader.is_focused(window), "the reader lost its keys");
            })
            .unwrap();
        harness.finish();
    }

    #[gpui::test]
    fn sending_conversation_message_clears_draft_on_acceptance(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let msg_path = format!("{base}/messages");
        let expected_msg_path = msg_path.clone();
        let read_path = format!("{base}/read");
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);
        let accepted = entry_json(11, true, "Looks solid", Some("delivered"));

        let mut harness = ConvHarness::open(
            "conv-send-accept",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
                core.route(
                    "POST",
                    &read_path,
                    FakeReply::ok(json!({ "read_through": 10, "unread": 0, "total": 1 })),
                );
                core.route(
                    "POST",
                    &msg_path,
                    FakeReply::ok(json!({ "result": "accepted", "entry": accepted })),
                );
            },
            cx,
        );

        let since = harness.core.requests().len();
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.submit_draft("Looks solid", cx);
            })
            .unwrap();
        let req = drive_until_request(
            &harness.core,
            &mut harness.visual,
            since,
            "POST",
            &expected_msg_path,
            TEST_TIMEOUT,
        );
        assert!(req.header("x-agent-interface-request-id").is_some());
        let body: Value = serde_json::from_slice(&req.body).expect("message json");
        assert_eq!(body["text"], json!("Looks solid"));

        wait_until(
            &mut harness.visual,
            harness.window,
            TEST_TIMEOUT,
            |c, cx| {
                c.draft(cx).is_empty()
                    && c.messages
                        .first()
                        .is_some_and(|m| m.delivery == Delivery::Stored)
                    && c.stored
                        .as_ref()
                        .and_then(|s| s.page.as_ref())
                        .is_some_and(|p| p.entries.iter().any(|e| e.id == 11))
            },
        );
        draw_window(&mut harness.visual);
        harness.finish();
    }

    #[gpui::test]
    fn refused_conversation_send_moves_back_into_composer_on_edit(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let msg_path = format!("{base}/messages");
        let expected_msg_path = msg_path.clone();
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);

        let mut harness = ConvHarness::open(
            "conv-send-refused",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
                core.route(
                    "POST",
                    &msg_path,
                    FakeReply::json(
                        422,
                        json!({
                            "result": "refused",
                            "error": "too_long",
                            "message": "Message too long."
                        }),
                    ),
                );
            },
            cx,
        );

        let since = harness.core.requests().len();
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.submit_draft("Oversized note", cx);
            })
            .unwrap();
        drive_until_request(
            &harness.core,
            &mut harness.visual,
            since,
            "POST",
            &expected_msg_path,
            TEST_TIMEOUT,
        );
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.messages
                .first()
                .is_some_and(|m| m.delivery == Delivery::NotSent("Message too long.".into()))
        });
        draw_window(&mut harness.visual);

        // Another text typed now doesn't take the refused one's place.
        let profile_id = harness.core.profile_id().to_owned();
        let key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.set_draft_for_test("Another note", cx);
            })
            .unwrap();
        drafts::reload_profile_for_test(&profile_id);
        let saved = drafts::get(&profile_id, &key).expect("both kept");
        assert!(matches!(
            saved.draft,
            Some(DraftData::Discussion { ref text, .. }) if text == "Another note"
        ));
        assert!(matches!(
            saved.outgoing.expect("refused message kept").payload,
            OutgoingPayload::StoredConversation { ref text, .. } if text == "Oversized note"
        ));

        harness
            .window
            .update(&mut harness.visual, |c, _, cx| c.set_draft_for_test("", cx))
            .unwrap();
        harness
            .window
            .update(&mut harness.visual, |c, window, cx| {
                // Sent to one of two agents, whose ID the message keeps.
                c.candidates = vec!["ada".into(), "ben".into()];
                for (name, id) in [("ada", "id-a"), ("ben", "id-b")] {
                    c.interaction_roles
                        .insert(name.into(), (id.into(), "received it".into()));
                }
                c.recipient = Some("ada".into());
                c.messages[0].recipient = Some("id-b".into());
                c.edit(0, window, cx);
            })
            .unwrap();
        harness.visual.run_until_parked();
        let chosen = harness
            .window
            .read_with(&harness.visual, |c, _| c.recipient.clone())
            .unwrap();
        assert_eq!(chosen.as_deref(), Some("ben"));
        let saved_for = |id: &str| {
            let record = drafts::get(&profile_id, &key).expect("kept draft");
            matches!(
                record.draft,
                Some(DraftData::Discussion { recipient: Some(ref saved), .. }) if saved == id
            )
        };
        assert!(saved_for("id-b"));

        // One who can't be chosen stays saved through an edit, so the agent a
        // reopened page starts with doesn't take its place.
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.restore_recipient(Some("id-gone".into()));
                assert_eq!(c.recipient, None);
                c.set_draft_for_test("Oversized note, edited", cx);
            })
            .unwrap();
        assert!(saved_for("id-gone"));
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.recipient = Some("ada".into());
                c.restore_draft(cx);
                assert_eq!(c.recipient, None);
                c.set_draft_for_test("Oversized note", cx);
            })
            .unwrap();
        draw_window(&mut harness.visual);
        assert!(
            drafts::get(&profile_id, &key)
                .is_some_and(|record| record.draft.is_some() && record.outgoing.is_none())
        );
        let (draft, delivery) = harness
            .window
            .read_with(&harness.visual, |c, cx| {
                (c.draft(cx).to_owned(), c.messages[0].delivery.clone())
            })
            .unwrap();
        assert_eq!(draft, "Oversized note");
        assert_eq!(delivery, Delivery::Moved);

        harness.finish();
    }

    /// Core answers a request it refused with the same refusal again, so one
    /// tried again after a refusal is a new request.
    #[gpui::test]
    fn refused_conversation_send_retries_with_a_new_request_id(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let msg_path = format!("{base}/messages");
        let expected = msg_path.clone();
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);
        let accepted = entry_json(12, true, "Retry me", Some("delivered"));
        let mut harness = ConvHarness::open(
            "conv-send-again",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
                core.enqueue(
                    "POST",
                    &msg_path,
                    FakeReply::refused(429, "rate_limited", "Too many messages."),
                );
                core.enqueue(
                    "POST",
                    &msg_path,
                    FakeReply::ok(json!({ "result": "accepted", "entry": accepted })),
                );
            },
            cx,
        );
        let mut ids = Vec::new();
        for delivery in [
            Delivery::NotSent("Too many messages.".into()),
            Delivery::Stored,
        ] {
            let since = harness.core.requests().len();
            let first = ids.is_empty();
            harness
                .window
                .update(&mut harness.visual, |c, _, cx| {
                    if first {
                        c.submit_draft("Retry me", cx);
                    } else {
                        c.retry(0, cx);
                    }
                })
                .unwrap();
            let sent = drive_until_request(
                &harness.core,
                &mut harness.visual,
                since,
                "POST",
                &expected,
                TEST_TIMEOUT,
            );
            ids.push(
                sent.header("x-agent-interface-request-id")
                    .unwrap()
                    .to_owned(),
            );
            wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
                c.messages.first().is_some_and(|m| m.delivery == delivery)
            });
        }
        assert_ne!(ids[0], ids[1]);
        harness.finish();
    }

    #[gpui::test]
    fn unknown_conversation_send_retries_with_same_request_id(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let msg_path = format!("{base}/messages");
        let expected_msg_path = msg_path.clone();
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);
        let accepted = entry_json(12, true, "Retry me", Some("delivered"));

        let mut harness = ConvHarness::open(
            "conv-send-retry",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
                core.enqueue(
                    "POST",
                    &msg_path,
                    FakeReply::json(500, json!({ "error": "server_error" })),
                );
                core.enqueue(
                    "POST",
                    &msg_path,
                    FakeReply::refused(409, "home_moved", "Moved."),
                );
                core.enqueue(
                    "POST",
                    &msg_path,
                    FakeReply::ok(json!({ "result": "accepted", "entry": accepted })),
                );
            },
            cx,
        );

        let since1 = harness.core.requests().len();
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.submit_draft("Retry me", cx);
            })
            .unwrap();
        let req1 = drive_until_request(
            &harness.core,
            &mut harness.visual,
            since1,
            "POST",
            &expected_msg_path,
            TEST_TIMEOUT,
        );
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.messages
                .first()
                .is_some_and(|m| matches!(m.delivery, Delivery::Unconfirmed(_)))
        });

        harness
            .window
            .update(&mut harness.visual, |c, _, cx| c.retry(0, cx))
            .unwrap();
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            matches!(c.messages[0].delivery, Delivery::Unconfirmed(_))
        });
        harness
            .window
            .read_with(&harness.visual, |c, _| {
                let moved = agent_interface_roster::profiles::Error::HomeMoved;
                assert_eq!(
                    c.messages[0].delivery,
                    Delivery::Unconfirmed(moved.home_repeated().unwrap().into())
                );
            })
            .unwrap();

        // Simulate restart: close window, reload profile drafts from disk, reopen on same core.
        let profile_id = harness.core.profile_id().to_owned();
        let _ = harness.window.update(&mut harness.visual, |c, _, cx| {
            c.visible.set(false);
            c.set_active(false, cx);
        });
        close_window(&mut harness.visual, harness.window);
        crate::desktop::drafts::reload_profile_for_test(&profile_id);
        let connection = harness.core.connection();
        let (reopened, mut visual2) = open_window(cx, move |window, cx| {
            let mut conv = Conversation::about_reference(
                ReferenceTarget {
                    connection,
                    kind: Kind::Document,
                    id: DOC_ID.into(),
                },
                Rc::new(Cell::new(true)),
                window,
                cx,
            );
            conv.set_active(true, cx);
            conv
        });
        wait_until(&mut visual2, reopened, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(|s| s.live())
                && c.messages
                    .first()
                    .is_some_and(|m| matches!(m.delivery, Delivery::Unconfirmed(_)))
        });

        let since2 = harness.core.requests().len();
        reopened
            .update(&mut visual2, |c, _, cx| c.retry(0, cx))
            .unwrap();
        let req2 = drive_until_request(
            &harness.core,
            &mut visual2,
            since2,
            "POST",
            &expected_msg_path,
            TEST_TIMEOUT,
        );
        let id1 = req1
            .header("x-agent-interface-request-id")
            .expect("first X-Agent-Interface-Request-ID");
        let id2 = req2
            .header("x-agent-interface-request-id")
            .expect("retry X-Agent-Interface-Request-ID");
        assert_eq!(id1, id2);
        assert_eq!(req1.json(), req2.json());
        wait_until(&mut visual2, reopened, TEST_TIMEOUT, |c, _| {
            c.messages
                .first()
                .is_some_and(|m| m.delivery == Delivery::Stored)
        });
        close_doc_conv(reopened, &mut visual2);
        drop(harness.core);
    }

    fn open_doc_conv(
        core: &FakeCore,
        id: &str,
        rev: Option<(&str, &str)>,
        cx: &mut gpui::TestAppContext,
    ) -> (WindowHandle<Conversation>, VisualTestContext) {
        let connection = core.connection();
        let id = id.to_owned();
        let rev = rev.map(|(r, l)| (r.to_owned(), l.to_owned()));
        let (win, mut vis) = open_window(cx, move |window, cx| {
            let target = ReferenceTarget {
                connection,
                kind: Kind::Document,
                id,
            };
            let mut conv = match rev {
                Some((r, l)) => Conversation::about_reference_with_revision(
                    target,
                    Some(r),
                    Some(l),
                    Rc::new(Cell::new(true)),
                    window,
                    cx,
                ),
                None => Conversation::about_reference(target, Rc::new(Cell::new(true)), window, cx),
            };
            conv.set_active(true, cx);
            conv
        });
        wait_until(&mut vis, win, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(|s| s.live())
        });
        (win, vis)
    }

    fn close_doc_conv(win: WindowHandle<Conversation>, vis: &mut VisualTestContext) {
        let _ = win.update(vis, |c, _, cx| {
            c.visible.set(false);
            c.set_active(false, cx);
        });
        close_window(vis, win);
    }

    #[gpui::test]
    fn restored_draft_shows_original_revision_and_dropped_image_labels(
        cx: &mut gpui::TestAppContext,
    ) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let core = FakeCore::start("conv-draft-rev");
        let profile_id = core.profile_id().to_owned();
        let key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        cx.update(|cx| {
            drafts::save_draft(
                &profile_id,
                &key,
                Some(DraftData::Discussion {
                    text: "Check figure 2".into(),
                    revision_id: Some("1".into()),
                    revision_label: Some("rev #1".into()),
                    recipient: None,
                    dropped_images: vec!["chart.png".into()],
                    place: None,
                }),
                cx,
            );
        });
        drafts::reload_profile_for_test(&profile_id);
        core.route(
            "GET",
            &path,
            FakeReply::ok(conversation_page(Vec::new(), None, None)),
        );
        let (window, mut visual) = open_doc_conv(&core, DOC_ID, Some(("2", "rev #2")), cx);
        draw_window(&mut visual);
        let (text, mismatch, dropped) = window
            .read_with(&visual, |c, cx| {
                (
                    c.draft(cx).to_owned(),
                    c.draft_revision_mismatch(),
                    c.dropped_images_notice.clone(),
                )
            })
            .unwrap();
        assert_eq!(text, "Check figure 2");
        assert!(mismatch.as_deref().is_some_and(|s| s.contains("rev #1")));
        assert!(dropped.as_deref().is_some_and(|s| s.contains("chart.png")));

        // Editing text and restarting a second time preserves dropped-image basename labels.
        window
            .update(&mut visual, |c, _, cx| {
                c.set_draft_for_test("Check figure 2 and 3", cx);
            })
            .unwrap();
        draw_window(&mut visual);
        close_doc_conv(window, &mut visual);
        drafts::reload_profile_for_test(&profile_id);

        let (window2, mut visual2) = open_doc_conv(&core, DOC_ID, Some(("2", "rev #2")), cx);
        draw_window(&mut visual2);
        let (text2, dropped2) = window2
            .read_with(&visual2, |c, cx| {
                (c.draft(cx).to_owned(), c.dropped_images_notice.clone())
            })
            .unwrap();
        assert_eq!(text2, "Check figure 2 and 3");
        assert!(dropped2.as_deref().is_some_and(|s| s.contains("chart.png")));

        // Stale empty pane clicking chooser metadata or ordinary NotSent Edit must not erase B.
        let (stale_win, mut stale_vis) = open_doc_conv(&core, DOC_ID, Some(("2", "rev #2")), cx);
        stale_win
            .update(&mut stale_vis, |conv, window, cx| {
                conv.draft_edit_gen = 0;
                conv.restored_dropped_images.clear();
                conv.field.update(cx, |f, cx| f.clear(cx));
                conv.recipient = Some("agent-a".into());
                conv.persist_draft_metadata(cx);
                conv.messages.push(Message::local(
                    "old-refused".into(),
                    Some(Via::Stored),
                    "Old refused text".into(),
                    None,
                    1.0,
                    Delivery::NotSent("Old failure".into()),
                ));
                conv.edit(0, window, cx);
            })
            .unwrap();
        draw_window(&mut stale_vis);
        let stale_draft = stale_win
            .read_with(&stale_vis, |c, cx| c.draft(cx).to_owned())
            .unwrap();
        assert!(stale_draft.is_empty());
        assert!(matches!(
            drafts::get(&profile_id, &key).and_then(|r| r.draft),
            Some(DraftData::Discussion { ref text, .. }) if text == "Check figure 2 and 3"
        ));
        close_doc_conv(stale_win, &mut stale_vis);
        close_doc_conv(window2, &mut visual2);

        // Uploaded-then-unknown -> restart -> exact same-ID retry allowed, Edit as new warns dropped.
        let img_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: "doc-uploaded-img".into(),
        });
        let img_path = "/api/conversations/document/doc-uploaded-img?limit=50";
        core.route(
            "GET",
            img_path,
            FakeReply::ok(conversation_page(Vec::new(), None, None)),
        );
        let recent_ms = drafts::now_ms().saturating_sub(5_000);
        let req_id = format!("{recent_ms:012x}70008000000000000000");
        drafts::mark_outgoing(
            &profile_id,
            &img_key,
            Outgoing {
                request_id: req_id,
                origin: Origin::from_identity(core.connection().identity()),
                was_uncertain: false,
                replay_conflicted: false,
                refused_reason: None,
                payload: OutgoingPayload::StoredConversation {
                    artifact_kind: Kind::Document,
                    artifact_id: "doc-uploaded-img".into(),
                    text: "See attached".into(),
                    recipient: None,
                    anchor: None,
                    anchor_label: Some("rev #1".into()),
                    attachments: vec!["att-1".into()],
                    uploaded_image_labels: vec!["diagram.png".into()],
                    dropped_images: Vec::new(),
                },
            },
        )
        .unwrap();
        drafts::reload_profile_for_test(&profile_id);
        let (img_win, mut img_vis) = open_doc_conv(&core, "doc-uploaded-img", None, cx);
        let (replay_blocked, edit_notice) = img_win
            .update(&mut img_vis, |c, window, cx| {
                let blocked = c.replay_block(&c.messages[0]);
                c.edit_uncertain(0, window, cx);
                (blocked, c.dropped_images_notice.clone())
            })
            .unwrap();
        assert!(
            replay_blocked.is_none(),
            "exact same-ID retry with uploaded attachment IDs must be allowed"
        );
        assert!(
            edit_notice
                .as_deref()
                .is_some_and(|s| s.contains("diagram.png")),
            "Edit as new after uploaded-then-unknown restart must warn image dropped: {edit_notice:?}"
        );
        close_doc_conv(img_win, &mut img_vis);
        drop(core);
    }

    #[gpui::test]
    fn send_a_type_b_close_a_refused_reopen_keeps_both_with_discard(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let msg_path = format!("{base}/messages");
        let expected_msg_path = msg_path.clone();
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);
        let mut harness = ConvHarness::open(
            "conv-send-a-type-b-refused",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
                core.enqueue(
                    "POST",
                    &msg_path,
                    FakeReply::json(
                        422,
                        json!({
                            "result": "refused",
                            "error": "too_long",
                            "message": "Message A refused by Core."
                        }),
                    ),
                );
            },
            cx,
        );
        let profile_id = harness.core.profile_id().to_owned();
        let key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        let since = harness.core.requests().len();

        // Populate A, send directly, then type B and close before A's background POST settles.
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.set_draft_for_test("Message A", cx);
            })
            .unwrap();
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.send(cx);
            })
            .unwrap();
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.set_draft_for_test("Message B", cx);
            })
            .unwrap();
        assert!(drafts::get(&profile_id, &key).is_some_and(|r| {
            matches!(
                r.draft,
                Some(DraftData::Discussion { ref text, .. }) if text == "Message B"
            )
        }));
        assert_eq!(drafts::unsent_count(&profile_id), Some(2));
        harness
            .window
            .update(&mut harness.visual, |c, window, cx| {
                c.visible.set(false);
                c.set_active(false, cx);
                window.remove_window();
            })
            .unwrap();

        // Drive A's background POST to Core's definite refusal after the pane closed.
        let sent_req = drive_until_request(
            &harness.core,
            &mut harness.visual,
            since,
            "POST",
            &expected_msg_path,
            TEST_TIMEOUT,
        );
        assert_eq!(sent_req.json()["text"], "Message A");
        harness.visual.run_until_parked();

        // Reload from disk: counted once, both A (NotSent, not uncertain) and B survive.
        drafts::reload_profile_for_test(&profile_id);
        assert_eq!(drafts::unsent_count(&profile_id), Some(1));
        let saved = drafts::get(&profile_id, &key).expect("record kept on disk");
        assert!(matches!(
            saved.draft,
            Some(DraftData::Discussion { ref text, .. }) if text == "Message B"
        ));
        let outgoing = saved.outgoing.expect("refused A kept in single slot");
        assert!(!outgoing.was_uncertain);
        assert_eq!(
            outgoing.refused_reason.as_deref(),
            Some("Message A refused by Core.")
        );

        // Reopen: both A and B present, A cannot replace B, B blocked until A discarded.
        let (reopened, mut visual2) = open_doc_conv(&harness.core, DOC_ID, None, cx);
        draw_window(&mut visual2);

        reopened
            .update(&mut visual2, |c, window, cx| {
                assert_eq!(c.draft(cx), "Message B");
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].text, "Message A");
                assert_eq!(
                    c.messages[0].delivery,
                    Delivery::NotSent("Message A refused by Core.".into())
                );
                assert!(!c.messages[0].was_uncertain);
                assert!(!c.can_send(cx));

                // Edit on A cannot replace B.
                c.edit(0, window, cx);
                assert_eq!(c.draft(cx), "Message B");
                assert_eq!(
                    c.messages[0].delivery,
                    Delivery::NotSent("Message A refused by Core.".into())
                );

                // Direct retry of a restored NotSent across a changed origin is blocked
                // (stays NotSent, never Unconfirmed, zero POSTs).
                let orig_origin = c.messages[0].origin.clone();
                c.messages[0].origin = Some(Origin {
                    installation_id: "other-install".into(),
                    lifecycle_id: "other-life".into(),
                });
                assert!(c.not_sent_origin_mismatch(&c.messages[0]));
                let before_retry = harness.core.requests().len();
                c.retry(0, cx);
                assert_eq!(harness.core.requests().len(), before_retry);
                assert!(matches!(c.messages[0].delivery, Delivery::NotSent(_)));
                assert!(!c.messages[0].was_uncertain);
                c.messages[0].origin = orig_origin;

                // Discard removes A only, leaving B intact and ready to send.
                c.discard_not_sent(0, cx);
                assert_eq!(c.messages[0].delivery, Delivery::Moved);
                assert_eq!(c.draft(cx), "Message B");
                assert!(c.can_send(cx));
            })
            .unwrap();
        let after_discard = drafts::get(&profile_id, &key).expect("B still persisted");
        assert!(after_discard.outgoing.is_none());
        assert!(matches!(
            after_discard.draft,
            Some(DraftData::Discussion { ref text, .. }) if text == "Message B"
        ));

        close_doc_conv(reopened, &mut visual2);
        drop(harness.core);
    }

    #[gpui::test]
    fn loading_older_conversation_page_prepends_entries_via_cursor(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let before_path = format!("{base}?limit=50&before=cur-10");
        let expected_before = before_path.clone();
        let newest = conversation_page(
            vec![entry_json(20, false, "Newest", None)],
            Some(20),
            Some("cur-10"),
        );
        let older = conversation_page(
            vec![
                entry_json(8, true, "Older one", Some("delivered")),
                entry_json(9, false, "Older two", None),
            ],
            Some(20),
            None,
        );

        let mut harness = ConvHarness::open(
            "conv-older-cursor",
            move |core| {
                core.route("GET", &path, FakeReply::ok(newest));
                core.route("GET", &before_path, FakeReply::ok(older));
            },
            cx,
        );

        // A pane that closed left a retry of an older message open.
        let key = harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                c.stored.as_ref().unwrap().entry_key(8)
            })
            .unwrap();
        open_redelivery(&key, "first");
        let since = harness.core.requests().len();
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| c.load_earlier(cx))
            .unwrap();
        drive_until_request(
            &harness.core,
            &mut harness.visual,
            since,
            "GET",
            &expected_before,
            TEST_TIMEOUT,
        );
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.stored
                .as_ref()
                .is_some_and(|s| s.earlier.len() == 2 && s.earlier_cursor.is_none())
        });
        draw_window(&mut harness.visual);
        let ids: Vec<u64> = harness
            .window
            .read_with(&harness.visual, |c, _| {
                c.stored
                    .as_ref()
                    .unwrap()
                    .earlier
                    .iter()
                    .map(|e| e.id)
                    .collect()
            })
            .unwrap();
        assert_eq!(ids, vec![8, 9]);
        assert!(!REDELIVERIES.with_borrow(|requests| requests.contains_key(&key)));
        harness.finish();
    }

    /// `count` messages by turns the person's and the agent's, from `first` on.
    fn turns(first: u64, count: u64) -> Vec<Value> {
        let body = "A sentence of an ordinary message, long enough to wrap. ".repeat(9);
        (first..first + count)
            .map(|id| entry_json(id, id % 2 == 0, &body, (id % 2 == 0).then_some("delivered")))
            .collect()
    }

    /// An open chat of `count` messages, #1001 on, with more before them.
    fn open_long(
        label: &str,
        count: u64,
        read_through: u64,
        cx: &mut gpui::TestAppContext,
    ) -> ConvHarness {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let newest = conversation_page(turns(1_001, count), Some(read_through), Some("cur"));
        let older = conversation_page(turns(901, 50), Some(read_through), None);
        let last = 1_000 + count;
        let mut harness = ConvHarness::open(
            label,
            move |core| {
                core.route("GET", &format!("{base}?limit=50"), FakeReply::ok(newest));
                core.route(
                    "GET",
                    &format!("{base}?limit=50&before=cur"),
                    FakeReply::ok(older),
                );
                core.route(
                    "POST",
                    &format!("{base}/read"),
                    FakeReply::ok(json!({ "read_through": last, "unread": 0, "total": last })),
                );
            },
            cx,
        );
        draw_window(&mut harness.visual);
        harness
    }

    impl ConvHarness {
        fn read<T>(&self, read: impl FnOnce(&Conversation) -> T) -> T {
            self.window.read_with(&self.visual, |c, _| read(c)).unwrap()
        }

        /// How far the top of the row `key`, or of a message's text, is below
        /// the thread's, if it is in sight.
        fn down(&self, key: &thread::Key) -> Option<f32> {
            self.read(|c| {
                let index = c.thread.rows.iter().position(|row| row.key == *key)?;
                let row = &c.thread.rows[index];
                let list = &c.thread.list;
                let bounds = if row.words.is_empty() {
                    list.bounds_for_item(index)?
                } else {
                    c.selection.borrow().painted_at(row.part)?
                };
                Some(f32::from(bounds.top() - list.viewport_bounds().top()))
            })
        }

        /// The first message whose top is in sight, and how far down it is.
        fn first_in_sight(&self) -> (thread::Key, f32) {
            self.read(|c| {
                c.thread
                    .rows
                    .iter()
                    .map(|row| row.key.clone())
                    .collect::<Vec<_>>()
            })
            .into_iter()
            .filter(|key| matches!(key, thread::Key::Stored(..)))
            .find_map(|key| {
                self.down(&key)
                    .filter(|down| *down >= 0.)
                    .map(|down| (key, down))
            })
            .expect("no message in sight")
        }

        /// Turn the wheel over the thread: `by` above 0 shows what is earlier.
        fn wheel(&mut self, by: f32) {
            let position = self.read(|c| c.thread.list.viewport_bounds().center());
            self.visual.simulate_event(gpui::ScrollWheelEvent {
                position,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(by))),
                ..Default::default()
            });
            draw_window(&mut self.visual);
        }

        /// Let Core's newest page hold these entries, and read it.
        fn receive(&mut self, entries: Vec<Value>, read_through: u64) {
            let last = entries.last().unwrap()["id"].as_u64().unwrap();
            self.core.route(
                "GET",
                &format!("/api/conversations/document/{DOC_ID}?limit=50"),
                FakeReply::ok(conversation_page(entries, Some(read_through), Some("cur"))),
            );
            self.window
                .update(&mut self.visual, |c, _, cx| c.refresh(cx))
                .unwrap();
            wait_until(&mut self.visual, self.window, TEST_TIMEOUT, |c, _| {
                c.stored.as_ref().unwrap().last() == Some(last)
            });
            draw_window(&mut self.visual);
        }
    }

    #[gpui::test]
    fn a_long_chat_draws_only_what_is_in_sight_and_copies_all(cx: &mut gpui::TestAppContext) {
        let mut harness = open_long("conv-long-select", 50, 1_050, cx);
        let (texts, painted) = harness.read(|c| {
            let selection = c.selection.borrow();
            (selection.texts(), selection.painted())
        });
        // The agent's name, then each message.
        assert_eq!(texts.len(), 51);
        assert!((2..20).contains(&painted), "{painted} texts were painted");
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.selection.borrow_mut().select_all();
                cx.notify();
            })
            .unwrap();
        // Drawing other rows, as scrolling does, leaves what is selected.
        for _ in 0..4 {
            harness.wheel(300.);
        }
        assert_eq!(
            harness.read(|c| c.selection.borrow().selected()),
            texts.join("\n\n")
        );
        harness.finish();
    }

    #[gpui::test]
    fn a_text_counts_as_painted_where_it_is(cx: &mut gpui::TestAppContext) {
        let harness = open_long("conv-long-places", 50, 1_050, cx);
        let (texts, thread) = harness.read(|c| {
            let selection = c.selection.borrow();
            let texts: Vec<_> = (1..=50)
                .filter_map(|part| selection.painted_at(part))
                .collect();
            (texts, c.thread.list.viewport_bounds())
        });
        assert!(texts.len() > 1);
        for pair in texts.windows(2) {
            assert!(pair[0].bottom() < pair[1].top(), "{pair:?} overlap");
        }
        assert!(texts.last().unwrap().bottom() < thread.bottom());
        harness.finish();
    }

    #[gpui::test]
    fn dragging_selects_across_messages_scrolled_out_of_sight(cx: &mut gpui::TestAppContext) {
        let mut harness = open_long("conv-long-drag", 50, 1_050, cx);
        let point = |harness: &ConvHarness, key: &thread::Key| {
            harness.read(|c| {
                let row = c.thread.rows.iter().find(|row| row.key == *key).unwrap();
                let text = c.selection.borrow().painted_at(row.part).unwrap();
                text.origin + gpui::point(px(30.), px(10.))
            })
        };
        let (from, _) = harness.first_in_sight();
        let at = point(&harness, &from);
        harness
            .visual
            .simulate_mouse_down(at, gpui::MouseButton::Left, Default::default());
        for _ in 0..8 {
            harness.wheel(300.);
        }
        assert_eq!(harness.down(&from), None, "it is still in sight");
        let (to, _) = harness.first_in_sight();
        let at = point(&harness, &to);
        harness
            .visual
            .simulate_mouse_move(at, gpui::MouseButton::Left, Default::default());
        draw_window(&mut harness.visual);
        let id = |key: &thread::Key| match key {
            thread::Key::Stored(id, _) => *id as usize,
            _ => unreachable!(),
        };
        let blocks = harness.read(|c| c.selection.borrow().selected().split("\n\n").count());
        assert_eq!(blocks, id(&from) - id(&to) + 1);
        harness.finish();
    }

    #[gpui::test]
    fn a_short_chat_rests_on_its_message_box(cx: &mut gpui::TestAppContext) {
        let harness = open_long("conv-short", 1, 1_001, cx);
        let (text, thread) = harness.read(|c| {
            let part = c.thread.rows.last().unwrap().part;
            let text = c.selection.borrow().painted_at(part).unwrap();
            (text, c.thread.list.viewport_bounds())
        });
        // Under the text, only its line of time and actions.
        assert!(text.top() > thread.center().y, "{text:?} in {thread:?}");
        assert!(thread.bottom() - text.bottom() < px(60.));
        assert!(harness.read(|c| c.thread.at_foot()));
        harness.finish();
    }

    #[gpui::test]
    fn a_new_reply_moves_only_a_chat_at_its_foot(cx: &mut gpui::TestAppContext) {
        let mut harness = open_long("conv-long-follow", 50, 1_050, cx);
        assert!(harness.read(|c| c.thread.at_foot()));
        harness.receive(turns(1_002, 50), 1_050);
        assert!(harness.read(|c| c.thread.at_foot()), "it did not follow");
        harness.wheel(700.);
        assert!(!harness.read(|c| c.thread.at_foot()));
        let before = harness.first_in_sight();
        let painted = harness.read(|c| c.painted);
        harness.receive(turns(1_003, 50), 1_051);
        assert_eq!(harness.first_in_sight(), before);
        assert_eq!(
            harness.read(|c| c.painted),
            painted,
            "a reply out of sight counts as read"
        );
        harness.wheel(-5_000.);
        assert!(harness.read(|c| c.thread.at_foot()));
        assert_eq!(harness.read(|c| c.painted), Some(1_052));
        harness.finish();
    }

    #[gpui::test]
    fn earlier_messages_leave_the_message_in_sight_in_place(cx: &mut gpui::TestAppContext) {
        let mut harness = open_long("conv-long-earlier", 50, 1_050, cx);
        for _ in 0..60 {
            harness.wheel(400.);
        }
        assert_eq!(harness.down(&thread::Key::Earlier), Some(0.));
        let (key, down) = harness.first_in_sight();
        assert_eq!(key, thread::Key::Stored(1_001, 0));
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| c.load_earlier(cx))
            .unwrap();
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().unwrap().earlier.len() == 50
        });
        draw_window(&mut harness.visual);
        let now = harness.down(&key).expect("it went out of sight");
        assert!((now - down).abs() < 1., "it moved from {down} to {now}");
        harness.finish();
    }

    #[gpui::test]
    fn messages_added_at_both_ends_leave_the_one_in_sight_in_place(cx: &mut gpui::TestAppContext) {
        // An interaction has a note under its first reply, which moves when
        // earlier messages hold a reply.
        for (label, kind) in [
            ("conv-long-ends", Kind::Document),
            ("conv-long-note", Kind::Interaction),
        ] {
            let mut harness = open_long(label, 50, 1_050, cx);
            harness
                .window
                .update(&mut harness.visual, |c, _, cx| {
                    c.stored.as_mut().unwrap().kind = kind;
                    cx.notify();
                })
                .unwrap();
            for _ in 0..60 {
                harness.wheel(400.);
            }
            let (key, down) = harness.first_in_sight();
            assert_eq!(key, thread::Key::Stored(1_001, 0));
            let read = |entries| -> Vec<stored::Entry> {
                let page: stored::Conversation =
                    serde_json::from_value(conversation_page(entries, None, None)).unwrap();
                page.entries
            };
            harness
                .window
                .update(&mut harness.visual, |c, _, cx| {
                    let stored = c.stored.as_mut().unwrap();
                    stored.earlier = read(turns(901, 50));
                    if kind == Kind::Document {
                        let page = stored.page.as_mut().unwrap();
                        page.entries.extend(read(turns(1_051, 1)));
                    }
                    cx.notify();
                })
                .unwrap();
            draw_window(&mut harness.visual);
            let now = harness.down(&key);
            assert!(
                now.is_some_and(|now| (now - down).abs() < 1.),
                "{label}: it moved from {down} to {now:?}"
            );
            harness.finish();
        }
    }

    #[gpui::test]
    fn a_chat_opens_with_its_new_line_part_way_down(cx: &mut gpui::TestAppContext) {
        let harness = open_long("conv-long-new", 50, 1_020, cx);
        let height = harness.read(|c| c.thread.list.viewport_bounds().size.height);
        let down = harness.down(&thread::Key::New).expect("not in sight");
        let at = f32::from(height) * crate::desktop::design::tokens().size.thread_new_at;
        assert!((down - at).abs() < 1., "{down} down, not {at}");
        assert_eq!(harness.read(|c| c.painted), None, "its end counts as read");
        harness.finish();
    }

    #[gpui::test]
    fn a_resized_chat_still_counts_the_messages_out_of_sight(cx: &mut gpui::TestAppContext) {
        let mut harness = open_long("conv-long-resize", 50, 1_050, cx);
        let measure = |harness: &ConvHarness| {
            harness.read(|c| {
                let list = &c.thread.list;
                (
                    list.viewport_bounds().size.width,
                    f32::from(list.max_offset_for_scrollbar().y),
                )
            })
        };
        let (width, _) = measure(&harness);
        harness
            .visual
            .simulate_resize(gpui::size(px(400.), px(600.)));
        draw_window(&mut harness.visual);
        let (narrow, most) = measure(&harness);
        assert!(narrow < width, "the thread kept its width");
        assert!(harness.read(|c| c.thread.at_foot()));
        assert!(most > 4_000., "50 messages count as {most} tall");
        harness.wheel(1_500.);
        let below = harness.read(|c| f32::from(c.thread.below()));
        assert!(below > 1_200., "a step of 1500 went {below}");
        harness.finish();
    }

    #[gpui::test]
    fn a_folded_message_keeps_the_thread_where_it_is(cx: &mut gpui::TestAppContext) {
        let mut harness = open_long("conv-long-fold", 50, 1_050, cx);
        let long: String = (1..=40).map(|line| format!("Line {line}\n\n")).collect();
        let mut entries = turns(1_002, 49);
        entries.push(entry_json(1_051, true, &long, Some("delivered")));
        entries.extend(turns(1_052, 1));
        harness.receive(entries, 1_052);
        harness.wheel(60.);
        let key = thread::Key::Stored(1_051, 0);
        let texts = harness.read(|c| c.selection.borrow().texts().len());
        let before = harness.down(&key).expect("not in sight");
        let mut toggle = || {
            harness
                .window
                .update(&mut harness.visual, |c, _, cx| {
                    let group = SharedString::from("conversation-entry-1051");
                    if !c.expanded.remove(&group) {
                        c.expanded.insert(group);
                    }
                    cx.notify();
                })
                .unwrap();
            draw_window(&mut harness.visual);
        };
        toggle();
        toggle();
        assert_eq!(harness.down(&key), Some(before));
        assert_eq!(harness.read(|c| c.selection.borrow().texts().len()), texts);
        harness.finish();
    }

    // `debug_bounds` is recorded only with debug assertions.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn show_more_keeps_the_pressed_messages_top_in_place(cx: &mut gpui::TestAppContext) {
        let mut harness = open_long("conv-expand-keeps-top", 50, 1_050, cx);
        let long: String = (1..=40).map(|line| format!("Line {line}\n\n")).collect();
        let mut entries = turns(1_002, 38);
        entries.push(entry_json(1_040, true, &long, Some("delivered")));
        entries.extend(turns(1_041, 10));
        entries.push(entry_json(1_051, true, &long, Some("delivered")));
        entries.extend(turns(1_052, 1));
        harness.receive(entries, 1_052);

        let viewport = harness.read(|c| c.thread.list.viewport_bounds());
        let visible_expand = |visual: &mut VisualTestContext, selector: &'static str| {
            visual.debug_bounds(selector).filter(|bounds| {
                bounds.top() >= viewport.top() && bounds.bottom() <= viewport.bottom()
            })
        };

        // At the foot: clicking Show more keeps the message's top where it was.
        assert!(harness.read(|c| c.thread.at_foot()));
        let foot_key = thread::Key::Stored(1_051, 0);
        let foot_group = SharedString::from("conversation-entry-1051");
        let foot_before = harness.down(&foot_key).expect("foot message not in sight");
        assert!(
            foot_before > 0.0,
            "expected foot message top below thread top: {foot_before}"
        );
        let foot_expand = visible_expand(&mut harness.visual, "conversation-entry-1051-expand")
            .expect("missing Show more button at foot");
        harness
            .visual
            .simulate_click(foot_expand.center(), gpui::Modifiers::none());
        harness.visual.run_until_parked();
        draw_window(&mut harness.visual);
        assert!(
            harness.read(|c| c.expanded.contains(&foot_group)),
            "Show more click at foot did not expand message"
        );
        let foot_after = harness
            .down(&foot_key)
            .expect("foot message top left view after Show more");
        assert!(
            (foot_after - foot_before).abs() <= 1.0,
            "foot message top moved from {foot_before} to {foot_after}"
        );

        // In the middle (scrolled up): clicking Show more keeps its top in place.
        let mid_key = thread::Key::Stored(1_040, 0);
        let mid_group = SharedString::from("conversation-entry-1040");
        for _ in 0..25 {
            if harness.down(&mid_key).is_some_and(|down| down >= 40.0)
                && visible_expand(&mut harness.visual, "conversation-entry-1040-expand").is_some()
            {
                break;
            }
            harness.wheel(150.);
        }
        assert!(
            !harness.read(|c| c.thread.at_foot()),
            "expected middle check to be scrolled above the foot"
        );
        let mid_before = harness.down(&mid_key).expect("middle message not in sight");
        let mid_expand = visible_expand(&mut harness.visual, "conversation-entry-1040-expand")
            .expect("missing Show more button in middle");
        harness
            .visual
            .simulate_click(mid_expand.center(), gpui::Modifiers::none());
        harness.visual.run_until_parked();
        draw_window(&mut harness.visual);
        assert!(
            harness.read(|c| c.expanded.contains(&mid_group)),
            "Show more click in middle did not expand message"
        );
        let mid_after = harness
            .down(&mid_key)
            .expect("middle message top left view after Show more");
        assert!(
            (mid_after - mid_before).abs() <= 1.0,
            "middle message top moved from {mid_before} to {mid_after}"
        );

        // Folding back ("Show less") after scrolling past the start clamps the
        // message's top back into sight at the top of the thread.
        for _ in 0..25 {
            if visible_expand(&mut harness.visual, "conversation-entry-1040-expand").is_some() {
                break;
            }
            harness.wheel(-150.);
        }
        assert!(
            harness.down(&mid_key).is_some_and(|top| top < 0.0),
            "expected expanded message top above viewport before Show less"
        );
        let mid_fold = visible_expand(&mut harness.visual, "conversation-entry-1040-expand")
            .expect("missing Show less button");
        harness
            .visual
            .simulate_click(mid_fold.center(), gpui::Modifiers::none());
        harness.visual.run_until_parked();
        draw_window(&mut harness.visual);
        assert!(
            !harness.read(|c| c.expanded.contains(&mid_group)),
            "Show less click did not fold message"
        );
        let folded_top = harness.down(&mid_key).expect("folded message not in sight");
        let mid_index = harness
            .read(|c| c.thread.rows.iter().position(|row| row.key == mid_key))
            .expect("middle row missing");
        let scroll_top = harness.read(|c| c.thread.list.logical_scroll_top());
        assert_eq!(
            scroll_top.item_ix, mid_index,
            "folded message row did not clamp to top of thread (text down: {folded_top})"
        );
        assert!(
            f32::from(scroll_top.offset_in_item).abs() <= 1.0,
            "folded message offset did not clamp to 0: {:?}",
            scroll_top.offset_in_item
        );
        assert!(
            (0.0..=32.0).contains(&folded_top),
            "folded message text not near viewport top: {folded_top}"
        );
        harness.finish();
    }

    /// One redraw of an open chat holding 50, 500 and 2,000 messages.
    #[gpui::test]
    #[ignore = "headless --release perf benchmark"]
    fn perf_r2_chat_redraw(cx: &mut gpui::TestAppContext) {
        let path = format!("/api/conversations/document/{DOC_ID}?limit=50");
        let newest = conversation_page(turns(10_001, 50), Some(10_050), None);
        let mut harness = ConvHarness::open(
            "conv-perf-redraw",
            move |core| core.route("GET", &path, FakeReply::ok(newest)),
            cx,
        );
        for earlier in [0, 450, 1_950] {
            let page: stored::Conversation =
                serde_json::from_value(conversation_page(turns(1, earlier), None, None)).unwrap();
            harness
                .window
                .update(&mut harness.visual, |c, _, cx| {
                    c.stored.as_mut().unwrap().earlier = page.entries;
                    cx.notify();
                })
                .unwrap();
            let mut samples = Vec::new();
            for run in 0..35 {
                let started = std::time::Instant::now();
                harness.visual.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                // The first few fill the caches a chat keeps between redraws.
                if run >= 5 {
                    samples.push(started.elapsed().as_secs_f64() * 1e3);
                }
            }
            samples.sort_by(f64::total_cmp);
            println!(
                "perf_r2_chat_redraw messages={} median_ms={:.2} p95_ms={:.2}",
                earlier + 50,
                samples[samples.len() / 2],
                samples[samples.len() * 95 / 100],
            );
        }
        harness.finish();
    }

    #[gpui::test]
    fn a_failed_older_page_says_so_until_it_is_read(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let before_path = format!("{base}?limit=50&before=cur-10");
        let newest = conversation_page(
            vec![entry_json(20, false, "Newest", None)],
            Some(20),
            Some("cur-10"),
        );
        let older = conversation_page(
            vec![entry_json(8, true, "Older one", Some("delivered"))],
            Some(20),
            None,
        );
        let mut harness = ConvHarness::open(
            "conv-older-fails",
            move |core| {
                core.route("GET", &path, FakeReply::ok(newest));
                core.enqueue("GET", &before_path, FakeReply::raw(500, "{}"));
                core.route("GET", &before_path, FakeReply::ok(older));
            },
            cx,
        );
        let load = |harness: &mut ConvHarness| {
            harness
                .window
                .update(&mut harness.visual, |c, _, cx| c.load_earlier(cx))
                .unwrap();
        };
        load(&mut harness);
        let failed = Some((stored::Error::Unavailable, true));
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.failed_read() == failed
        });
        // Reading the newest page again doesn't hide what still isn't read.
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| c.refresh(cx))
            .unwrap();
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(|stored| !stored.reading)
        });
        draw_window(&mut harness.visual);
        harness
            .window
            .read_with(&harness.visual, |c, _| assert_eq!(c.failed_read(), failed))
            .unwrap();
        load(&mut harness);
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.failed_read().is_none() && c.stored.as_ref().is_some_and(|s| s.earlier.len() == 1)
        });
        harness.finish();
    }

    #[gpui::test]
    fn older_by_id_refresh_failure_keeps_newest_warns_and_retries_failed_slice(
        cx: &mut gpui::TestAppContext,
    ) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let ids = |range: std::ops::RangeInclusive<u64>| {
            range.map(|id| id.to_string()).collect::<Vec<_>>().join(",")
        };
        let first_path = format!("{base}?limit=50&entries={}", ids(1..=50));
        let second_path = format!("{base}?limit=50&entries={}", ids(51..=100));
        let initial = conversation_page(
            vec![entry_json(200, false, "Newest", None)],
            Some(200),
            None,
        );
        let updated = conversation_page(
            vec![
                entry_json(200, false, "Newest", None),
                entry_json(201, false, "Fresh reply", None),
            ],
            Some(201),
            None,
        );
        let delivered = |id| {
            conversation_page(
                vec![entry_json(id, true, "Pending", Some("delivered"))],
                Some(201),
                None,
            )
        };
        let mut harness = ConvHarness::open(
            "conv-older-by-id-fail",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
            },
            cx,
        );
        let earlier_entries: Vec<stored::Entry> = (1..=100u64)
            .map(|id| {
                serde_json::from_value(entry_json(id, true, "Pending", Some("pending"))).unwrap()
            })
            .collect();
        harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                c.stored.as_mut().unwrap().earlier = earlier_entries;
            })
            .unwrap();
        let newest_path = format!("{base}?limit=50");
        harness
            .core
            .route("GET", &newest_path, FakeReply::ok(updated));
        harness
            .core
            .enqueue("GET", &first_path, FakeReply::raw(500, "{}"));
        harness
            .core
            .enqueue("GET", &first_path, FakeReply::raw(200, "not-json"));
        harness
            .core
            .route("GET", &first_path, FakeReply::ok(delivered(1)));
        harness
            .core
            .route("GET", &second_path, FakeReply::ok(delivered(51)));

        let is_delivered = |c: &Conversation, index: usize| {
            matches!(
                c.stored.as_ref().unwrap().earlier[index].body,
                stored::Body::Message {
                    delivery: Some(stored::Delivery::Delivered),
                    ..
                }
            )
        };
        for (manual, expected, first_done, second_done) in [
            (false, Some(stored::Error::Unavailable), false, false),
            (true, Some(stored::Error::Unreadable), false, false),
            (false, Some(stored::Error::Unreadable), false, true),
            (true, None, true, true),
        ] {
            harness
                .window
                .update(&mut harness.visual, |c, _, cx| {
                    if manual {
                        c.retry_refresh(cx);
                    } else {
                        c.refresh(cx);
                    }
                })
                .unwrap();
            wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
                c.stored.as_ref().is_some_and(|s| !s.reading)
            });
            draw_window(&mut harness.visual);
            harness
                .window
                .read_with(&harness.visual, |c, _| {
                    assert_eq!(c.failed_read(), expected.map(|e| (e, false)));
                    assert!(c.earlier_error.is_none());
                    assert_eq!(c.stored.as_ref().unwrap().last(), Some(201));
                    assert_eq!(is_delivered(c, 0), first_done);
                    assert_eq!(is_delivered(c, 50), second_done);
                })
                .unwrap();
        }
        harness.finish();
    }

    #[gpui::test]
    fn redelivering_failed_stored_entry_posts_to_redeliver_route(cx: &mut gpui::TestAppContext) {
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let redeliver_path = format!("{base}/messages/42/redeliver");
        let expected_redeliver = redeliver_path.clone();
        let initial = conversation_page(
            vec![entry_json(42, true, "Missed message", Some("failed"))],
            Some(42),
            None,
        );
        let queued = entry_json(42, true, "Missed message", Some("pending"));

        let mut harness = ConvHarness::open(
            "conv-redeliver",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
                core.route(
                    "POST",
                    &redeliver_path,
                    FakeReply::ok(json!({ "result": "queued", "entry": queued })),
                );
            },
            cx,
        );

        // Another pane asked already and got no answer: its request repeats.
        let unanswered = uuid::Uuid::now_v7().simple().to_string();
        let key = harness
            .window
            .update(&mut harness.visual, |c, _, _| {
                c.stored.as_ref().unwrap().entry_key(42)
            })
            .unwrap();
        open_redelivery(&key, &unanswered);
        // It arrives before the answer, which says it still waits, is here.
        let arrived = entry_json(42, true, "Missed message", Some("delivered"));
        harness.core.route(
            "GET",
            &format!("{base}?limit=50"),
            FakeReply::ok(conversation_page(vec![arrived], Some(42), None)),
        );
        let since = harness.core.requests().len();
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| c.redeliver(42, cx))
            .unwrap();
        let req = drive_until_request(
            &harness.core,
            &mut harness.visual,
            since,
            "POST",
            &expected_redeliver,
            TEST_TIMEOUT,
        );
        assert_eq!(
            req.header("x-agent-interface-request-id"),
            Some(unanswered.as_str())
        );
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(|s| {
                s.redelivery.is_empty()
                    && s.page.as_ref().is_some_and(|p| {
                        p.entries.iter().any(|e| {
                            e.id == 42
                                && matches!(
                                    e.body,
                                    stored::Body::Message {
                                        delivery: Some(stored::Delivery::Delivered),
                                        ..
                                    }
                                )
                        })
                    })
            })
        });
        assert!(!REDELIVERIES.with_borrow(|requests| requests.contains_key(&key)));
        draw_window(&mut harness.visual);
        harness.finish();
    }

    #[gpui::test]
    fn attaching_valid_png_file_adds_draft_image(cx: &mut gpui::TestAppContext) {
        use std::io::Write;
        let path = format!("/api/conversations/document/{DOC_ID}?limit=50");
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);
        let mut harness = ConvHarness::open(
            "conv-attach-png",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
            },
            cx,
        );

        let mut file = tempfile::Builder::new().suffix(".png").tempfile().unwrap();
        file.write_all(&tiny_png_bytes()).unwrap();
        file.flush().unwrap();

        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.attach(vec![images::Source::File(file.path().to_path_buf())], cx);
            })
            .unwrap();
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.loading_images == 0 && c.draft_images.len() == 1
        });
        draw_window(&mut harness.visual);

        assert_eq!(
            harness
                .window
                .read_with(&harness.visual, |c, _| (
                    c.draft_images[0].media_type,
                    c.image_note.clone()
                ))
                .unwrap(),
            ("image/png", None)
        );
        // A discarded message keeps neither the bytes nor the pixels.
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                let mut message = Message::local(
                    "r".into(),
                    Some(Via::Stored),
                    "With a picture".into(),
                    None,
                    0.0,
                    Delivery::NotSent("Refused.".into()),
                );
                message.images = std::mem::take(&mut c.draft_images);
                c.messages.push(message);
                c.discard_not_sent(c.messages.len() - 1, cx);
                assert!(c.messages.last().unwrap().images.is_empty());
                assert_eq!(c.retired.len(), 1);

                // What is written on the shown content names the part chosen.
                c.anchor = Some("Runs!C4".into());
                let shown = c.draft_binding.as_ref().unwrap().revision_id.clone();
                c.draft_revision = Some((shown, "rev 1".into()));
                c.set_draft_for_test("About this cell", cx);
                c.send(cx);
                assert_eq!(
                    c.messages.last().unwrap().anchor.as_deref(),
                    Some("Runs!C4")
                );
            })
            .unwrap();
        harness.finish();
    }

    #[gpui::test]
    fn dropping_an_image_file_on_the_conversation_adds_it_to_the_draft(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{ExternalPaths, FileDropEvent, point, px};
        use std::io::Write;
        let path = format!("/api/conversations/document/{DOC_ID}?limit=50");
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);
        let mut harness = ConvHarness::open(
            "conv-drop-png",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
            },
            cx,
        );

        let mut file = tempfile::Builder::new().suffix(".png").tempfile().unwrap();
        file.write_all(&tiny_png_bytes()).unwrap();
        file.flush().unwrap();

        let position = point(px(40.0), px(120.0));
        let paths = ExternalPaths([file.path().to_path_buf()].into_iter().collect());
        harness
            .visual
            .simulate_event(FileDropEvent::Entered { position, paths });
        harness
            .visual
            .simulate_event(FileDropEvent::Submit { position });
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.loading_images == 0 && c.draft_images.len() == 1
        });
        harness.finish();
    }

    #[gpui::test]
    fn a_note_dropped_on_the_conversation_goes_into_the_draft_at_the_caret(
        cx: &mut gpui::TestAppContext,
    ) {
        let path = format!("/api/conversations/document/{DOC_ID}?limit=50");
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);
        let mut harness = ConvHarness::open(
            "conv-drop-note",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
            },
            cx,
        );
        let drag = crate::desktop::notes::NoteDrag::of_new_note_for_test("Plan", "ship it");
        harness
            .window
            .update(&mut harness.visual, |c, window, cx| {
                c.field.update(cx, |f, cx| f.set_value("See: ", cx));
                c.drop_note(&drag, window, cx);
            })
            .unwrap();
        assert_eq!(
            harness
                .window
                .read_with(&harness.visual, |c, cx| c.draft(cx).to_owned())
                .unwrap(),
            "See: Note: Plan\n\nship it"
        );
        harness.finish();
    }

    #[gpui::test]
    fn attaching_unsupported_file_surfaces_inline_format_error(cx: &mut gpui::TestAppContext) {
        use std::io::Write;
        let path = format!("/api/conversations/document/{DOC_ID}?limit=50");
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);
        let mut harness = ConvHarness::open(
            "conv-attach-bad-type",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
            },
            cx,
        );

        let mut file = tempfile::Builder::new().suffix(".txt").tempfile().unwrap();
        file.write_all(b"not an image").unwrap();
        file.flush().unwrap();

        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.attach(vec![images::Source::File(file.path().to_path_buf())], cx);
            })
            .unwrap();
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.loading_images == 0 && c.image_note.is_some()
        });
        draw_window(&mut harness.visual);

        assert_eq!(
            harness
                .window
                .read_with(&harness.visual, |c, _| (
                    c.draft_images.len(),
                    c.image_note.clone()
                ))
                .unwrap(),
            (
                0,
                Some("Only PNG, JPEG, GIF and WebP images can be sent.".into())
            )
        );
        harness.finish();
    }

    #[gpui::test]
    fn attaching_oversized_image_surfaces_inline_size_error(cx: &mut gpui::TestAppContext) {
        use std::io::Write;
        let path = format!("/api/conversations/document/{DOC_ID}?limit=50");
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);
        let mut harness = ConvHarness::open(
            "conv-attach-oversize",
            move |core| {
                core.route("GET", &path, FakeReply::ok(initial));
            },
            cx,
        );

        let mut bytes = tiny_png_bytes();
        bytes.resize(stored::IMAGE_LIMIT + 1, 0);
        let mut file = tempfile::Builder::new().suffix(".png").tempfile().unwrap();
        file.write_all(&bytes).unwrap();
        file.flush().unwrap();

        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.attach(vec![images::Source::File(file.path().to_path_buf())], cx);
            })
            .unwrap();
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.loading_images == 0 && c.image_note.is_some()
        });
        draw_window(&mut harness.visual);

        assert_eq!(
            harness
                .window
                .read_with(&harness.visual, |c, _| (
                    c.draft_images.len(),
                    c.image_note.clone()
                ))
                .unwrap(),
            (0, Some("An image can be at most 10 MB.".into()))
        );
        harness.finish();
    }

    #[gpui::test]
    fn leaving_pane_with_unsent_conversation_draft_warns_before_leaving(
        cx: &mut gpui::TestAppContext,
    ) {
        let doc: Value = serde_json::from_str(include_str!(
            "../../../../../roster/src/views/fixtures/document-summary.json"
        ))
        .expect("document summary fixture");
        let mut listed = doc.clone();
        listed.as_object_mut().unwrap().remove("html");
        let mut harness = BoundViewHarness::open_section(
            "conv-leave-warn",
            Section::Documents,
            move |core| {
                core.route(
                    "GET",
                    "/api/documents?limit=100",
                    FakeReply::ok(json!({
                        "items": [listed],
                        "has_more": false,
                        "next_before_id": null
                    })),
                );
                core.route_document(41, &doc);
                core.route(
                    "GET",
                    &format!("/api/documents/{DOC_ID}/revisions?limit=1"),
                    FakeReply::ok(json!({ "items": [] })),
                );
                core.route(
                    "GET",
                    &format!("/api/conversations/document/{DOC_ID}?limit=50"),
                    FakeReply::ok(conversation_page(vec![], None, None)),
                );
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));
        harness.draw();

        // Open the document so its Conversation entity is created, then enter a draft.
        let document = harness.read(|pane, _| match &pane.data {
            Some(Data::Reports(page)) => page.items[0].clone(),
            _ => panic!("expected documents"),
        });
        harness.update(|pane, _, cx| {
            crate::desktop::views::reports::open_record(pane, document, cx);
        });
        harness.draw();
        harness.update(|pane, _, cx| {
            let conv = pane.conversation.clone().expect("document conversation");
            conv.update(cx, |c, cx| {
                c.field
                    .update(cx, |f, cx| f.set_value("Unfinished follow-up", cx));
            });
        });

        // First leave sets leave_warned (showing LEAVE_WARNING) without emitting ViewEvent::Leave.
        harness.update(|pane, _, cx| pane.leave(cx));
        harness.draw();
        assert!(harness.read(|pane, _| pane.leave_warned));
        assert!(
            harness
                .events
                .borrow()
                .iter()
                .all(|e| !matches!(e, ViewEvent::Leave))
        );

        // Second leave confirms and emits ViewEvent::Leave.
        harness.update(|pane, _, cx| pane.leave(cx));
        harness.draw();
        assert!(
            harness
                .events
                .borrow()
                .iter()
                .any(|e| matches!(e, ViewEvent::Leave))
        );

        harness.finish();
    }

    #[gpui::test]
    fn image_upload_reuses_request_id_across_upload_retries_and_rotates_on_unknown_attachment(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::io::Write;
        let base = format!("/api/conversations/document/{DOC_ID}");
        let page_path = format!("{base}?limit=50");
        let upload_path = format!("{base}/attachments");
        let msg_path = format!("{base}/messages");
        let initial = conversation_page(vec![entry_json(10, false, "Ready", None)], Some(10), None);
        let (u_path, m_path) = (upload_path.clone(), msg_path.clone());
        let mut harness = ConvHarness::open(
            "conv-img-req-id",
            move |core| {
                core.route("GET", &page_path, FakeReply::ok(initial));
                core.enqueue("POST", &u_path, FakeReply::raw(504, "{}"));
                core.enqueue(
                    "POST",
                    &u_path,
                    FakeReply::json(
                        503,
                        json!({
                            "detail": {
                                "code": "unavailable",
                                "reason": "image_upload_busy",
                                "message": "Another upload is in progress."
                            }
                        }),
                    ),
                );
                core.enqueue(
                    "POST",
                    &u_path,
                    FakeReply::json(201, json!({"attachment_id": "att-1"})),
                );
                core.enqueue(
                    "POST",
                    &u_path,
                    FakeReply::json(201, json!({"attachment_id": "att-2"})),
                );
                core.enqueue(
                    "POST",
                    &m_path,
                    FakeReply::refused(400, "unknown_attachment", "Attachment expired."),
                );
                core.enqueue(
                    "POST",
                    &m_path,
                    FakeReply::ok(json!({
                        "result": "accepted",
                        "entry": entry_json(11, true, "With a picture", Some("delivered"))
                    })),
                );
            },
            cx,
        );

        let mut file = tempfile::Builder::new().suffix(".png").tempfile().unwrap();
        file.write_all(&tiny_png_bytes()).unwrap();
        file.flush().unwrap();

        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.attach(vec![images::Source::File(file.path().to_path_buf())], cx);
            })
            .unwrap();
        wait_until(&mut harness.visual, harness.window, TEST_TIMEOUT, |c, _| {
            c.loading_images == 0 && c.draft_images.len() == 1
        });

        // Attempt 1: 504 -> Upload::Unknown; Attempt 2: 503 busy -> Upload::Refused;
        // Attempt 3: 201 att-1 then message 400 unknown_attachment -> upload_again rotates ID;
        // Attempt 4: 201 att-2 with new upload request ID then message accepted with att-2.
        harness
            .window
            .update(&mut harness.visual, |c, _, cx| {
                c.set_draft_for_test("With a picture", cx);
                c.send(cx);
            })
            .unwrap();
        wait_until(
            &mut harness.visual,
            harness.window,
            TEST_TIMEOUT,
            |c, cx| !c.sending_images(cx) && matches!(c.messages[0].delivery, Delivery::NotSent(_)),
        );

        for expected in ["Another upload is in progress.", "Attachment expired."] {
            harness
                .window
                .update(&mut harness.visual, |c, _, cx| c.retry(0, cx))
                .unwrap();
            wait_until(
                &mut harness.visual,
                harness.window,
                TEST_TIMEOUT,
                |c, cx| {
                    !c.sending_images(cx)
                        && matches!(
                            c.messages[0].delivery,
                            Delivery::NotSent(ref why) if why.contains(expected)
                        )
                },
            );
        }

        harness
            .window
            .update(&mut harness.visual, |c, _, cx| c.retry(0, cx))
            .unwrap();
        wait_until(
            &mut harness.visual,
            harness.window,
            TEST_TIMEOUT,
            |c, cx| !c.sending_images(cx) && matches!(c.messages[0].delivery, Delivery::Stored),
        );

        let recorded = harness.core.requests();
        let upload_ids: Vec<String> = recorded
            .iter()
            .filter(|r| r.method == "POST" && r.path == upload_path)
            .map(|r| {
                r.header("x-agent-interface-request-id")
                    .expect("upload request id header")
                    .to_owned()
            })
            .collect();
        let msg_attachments: Vec<serde_json::Value> = recorded
            .iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| r.json()["attachments"].clone())
            .collect();
        harness.finish();

        assert_eq!(upload_ids.len(), 4);
        assert!(!upload_ids[0].is_empty());
        assert_eq!(upload_ids[0], upload_ids[1]);
        assert_eq!(upload_ids[1], upload_ids[2]);
        assert_ne!(upload_ids[2], upload_ids[3]);
        assert_eq!(msg_attachments, vec![json!(["att-1"]), json!(["att-2"])]);
    }

    fn doc_41_fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../../roster/src/views/fixtures/document-summary.json"
        ))
        .expect("document summary fixture")
    }

    fn doc_revision_payload(
        id: u64,
        document_id: &str,
        title: &str,
        supersedes_id: Option<u64>,
        superseded_by: Option<u64>,
        html: &str,
    ) -> Value {
        use sha2::{Digest, Sha256};
        let digest = format!("{:x}", Sha256::digest(html.as_bytes()));
        json!({
            "id": id,
            "document_id": document_id,
            "author_id": "019a7b201f007a528b136c4d2e9f0a17",
            "author_name": "builder",
            "agent_name": "builder",
            "title": title,
            "summary": "Revision summary.",
            "created_at": "2026-11-10T12:00:00Z",
            "content_bytes": html.len(),
            "content_sha256": digest,
            "supersedes_id": supersedes_id,
            "superseded_by": superseded_by,
            "html": html
        })
    }

    fn revision_of_metadata(
        metadata: &agent_interface_roster::views::DocumentMetadata,
        to: u64,
    ) -> agent_interface_roster::views::DocumentMetadata {
        let mut revision = metadata.clone();
        revision.id = to;
        revision.created_at = String::new();
        revision.content_bytes = 0;
        revision.supersedes_id = None;
        revision.superseded_by = None;
        revision
    }

    fn open_document_revision(
        harness: &mut BoundViewHarness,
        metadata: agent_interface_roster::views::DocumentMetadata,
    ) {
        let target_id = metadata.id;
        harness.update(|pane, _, cx| {
            pane.occlude_web(true);
            crate::desktop::views::documents::open(pane, metadata, cx);
        });
        harness.wait_until(|pane, _| {
            pane.documents
                .loaded
                .as_ref()
                .is_some_and(|m| m.id == target_id)
        });
        harness.draw();
    }

    fn open_two_revision_document(
        label: &str,
        extra_routes: impl FnOnce(&FakeCore, &str),
        cx: &mut gpui::TestAppContext,
    ) -> (
        BoundViewHarness,
        agent_interface_roster::views::DocumentMetadata,
        String,
        DraftKey,
        String,
    ) {
        let rev41 = doc_41_fixture();
        let rev42 = doc_revision_payload(
            42,
            DOC_ID,
            "How the queue works",
            Some(41),
            None,
            "<h1>Queue v2</h1>\n",
        );
        let mut list_doc = rev42.clone();
        list_doc.as_object_mut().unwrap().remove("html");
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let setup_base = conv_base.clone();

        let mut harness = BoundViewHarness::open_section(
            label,
            Section::Documents,
            move |core| {
                core.route(
                    "GET",
                    "/api/documents?limit=100",
                    FakeReply::ok(json!({
                        "items": [list_doc],
                        "has_more": false,
                        "next_before_id": null
                    })),
                );
                core.route_document(42, &rev42);
                core.route_document(41, &rev41);
                core.route(
                    "GET",
                    &format!("/api/documents/{DOC_ID}/revisions?limit=1"),
                    FakeReply::ok(json!({
                        "items": [{
                            "revision_id": "42",
                            "created_at": "2026-11-10T12:00:00Z",
                            "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                            "author_name": "builder",
                            "agent_name": "builder"
                        }]
                    })),
                );
                core.route(
                    "GET",
                    &conv_path,
                    FakeReply::ok(conversation_page(vec![], None, None)),
                );
                extra_routes(core, &setup_base);
            },
            cx,
        );
        harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));

        let meta42 = harness.read(|pane, _| match &pane.data {
            Some(Data::Reports(page)) => match &page.items[0].content {
                ReportContent::Document(meta) => meta.clone(),
                _ => panic!("expected document"),
            },
            _ => panic!("expected reports"),
        });
        let profile_id = harness.core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });

        open_document_revision(&mut harness, meta42.clone());
        harness.update(|pane, window, cx| {
            let conv = pane.conversation.clone().expect("rev 42 conversation");
            conv.update(cx, |c, cx| c.open_panel(window, cx));
        });
        harness.draw();
        harness.wait_until(|pane, cx| {
            pane.conversation
                .as_ref()
                .is_some_and(|conv| conv.read(cx).stored.as_ref().is_some_and(Stored::live))
        });

        (harness, meta42, profile_id, draft_key, msg_path)
    }

    #[gpui::test]
    fn returning_to_earlier_document_revision_clears_sent_draft(cx: &mut gpui::TestAppContext) {
        let (mut harness, meta42, profile_id, draft_key, expected_msg_path) =
            open_two_revision_document(
                "doc-rev-draft-stale-after-send",
                |core, conv_base| {
                    let msg_path = format!("{conv_base}/messages");
                    let read_path = format!("{conv_base}/read");
                    core.route(
                        "POST",
                        &read_path,
                        FakeReply::ok(json!({ "read_through": 102, "unread": 0, "total": 2 })),
                    );
                    core.enqueue(
                        "POST",
                        &msg_path,
                        FakeReply::ok(json!({
                            "result": "accepted",
                            "entry": entry_json(
                                101,
                                true,
                                "Please verify the total",
                                Some("delivered")
                            )
                        })),
                    );
                    core.enqueue(
                        "POST",
                        &msg_path,
                        FakeReply::ok(json!({
                            "result": "accepted",
                            "entry": entry_json(
                                102,
                                true,
                                "Please verify the total",
                                Some("delivered")
                            )
                        })),
                    );
                },
                cx,
            );

        harness.update(|pane, _, cx| {
            let conv = pane.conversation.clone().expect("rev 42 conversation");
            conv.update(cx, |c, cx| {
                c.set_draft_for_test("Please verify the total", cx);
            });
        });
        harness.wait_until(|_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|record| {
                matches!(
                    record.draft,
                    Some(DraftData::Discussion { ref text, .. })
                        if text == "Please verify the total"
                )
            })
        });

        // Step to rev 41: Chat stays open, carries the shared draft with origin "42".
        let meta41 = revision_of_metadata(&meta42, 41);
        open_document_revision(&mut harness, meta41);
        harness.wait_until(|pane, cx| {
            pane.conversation
                .as_ref()
                .is_some_and(|conv| conv.read(cx).stored.as_ref().is_some_and(Stored::live))
        });
        let (rev41_open, rev41_draft, rev41_origin) = harness.read(|pane, cx| {
            let conv = pane.conversation.as_ref().expect("rev 41 conversation");
            let c = conv.read(cx);
            (
                c.panel_is_open(),
                c.draft(cx).to_owned(),
                c.draft_revision.as_ref().and_then(|(id, _)| id.clone()),
            )
        });
        assert!(rev41_open, "Chat panel should stay open across revisions");
        assert_eq!(rev41_draft, "Please verify the total");
        assert_eq!(rev41_origin.as_deref(), Some("42"));

        // Send from rev 41 using the actual send action and wait for settlement.
        harness.update(|pane, _, cx| {
            let conv = pane.conversation.clone().expect("rev 41 conversation");
            conv.update(cx, |c, cx| c.send(cx));
        });
        harness.wait_until(|pane, cx| {
            let settled = pane.conversation.as_ref().is_some_and(|conv| {
                conv.read(cx)
                    .messages
                    .last()
                    .is_some_and(|m| m.delivery == Delivery::Stored)
            });
            let store_cleared = drafts::get(&profile_id, &draft_key)
                .is_none_or(|record| record.draft.is_none() && record.outgoing.is_none());
            settled && store_cleared
        });

        let first_posts: Vec<_> = harness
            .core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == expected_msg_path)
            .collect();
        assert_eq!(first_posts.len(), 1);
        let first_body = first_posts[0].json();
        assert_eq!(first_body["text"], json!("Please verify the total"));
        assert_eq!(first_body["anchor"]["revision_id"], json!("42"));

        // Return to rev 42 and inspect its composer before touching it.
        open_document_revision(&mut harness, meta42);
        let (returning_draft, returning_can_send) = harness.read(|pane, cx| {
            let conv = pane.conversation.as_ref().expect("rev 42 conversation");
            let c = conv.read(cx);
            (c.draft(cx).to_owned(), c.can_send(cx))
        });

        // Invoke c.send(cx) on the returning field as-is (never submit_draft).
        harness.update(|pane, _, cx| {
            let conv = pane.conversation.clone().expect("rev 42 conversation");
            conv.update(cx, |c, cx| c.send(cx));
        });
        if returning_can_send {
            harness.wait_until(|pane, cx| {
                pane.conversation.as_ref().is_some_and(|conv| {
                    conv.read(cx)
                        .messages
                        .last()
                        .is_some_and(|m| m.delivery == Delivery::Stored)
                })
            });
        }

        let msg_posts: Vec<(Option<String>, Value)> = harness
            .core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == expected_msg_path)
            .map(|r| {
                (
                    r.header("x-agent-interface-request-id").map(str::to_owned),
                    r.json(),
                )
            })
            .collect();
        harness.finish();

        assert!(
            returning_draft.is_empty(),
            "rev 42 retained stale sent draft {returning_draft:?} (can_send={returning_can_send}, message POSTs={msg_posts:?})"
        );
        assert!(
            !returning_can_send,
            "Send should be unavailable after returning to rev 42"
        );
        assert_eq!(
            msg_posts.len(),
            1,
            "returning to rev 42 sent a duplicate message: {msg_posts:?}"
        );
    }

    /// A hidden conversation keeps the old text in its field. It is no draft
    /// once another revision sent it, and must not hold the conversation.
    #[gpui::test]
    fn a_hidden_revision_has_no_draft_left_once_another_one_sent_it(cx: &mut gpui::TestAppContext) {
        let (mut harness, meta42, profile_id, draft_key, _) = open_two_revision_document(
            "doc-rev-draft-sent-elsewhere",
            |core, conv_base| {
                core.route(
                    "POST",
                    &format!("{conv_base}/read"),
                    FakeReply::ok(json!({ "read_through": 101, "unread": 0, "total": 1 })),
                );
                core.enqueue(
                    "POST",
                    &format!("{conv_base}/messages"),
                    FakeReply::ok(json!({
                        "result": "accepted",
                        "entry": entry_json(101, true, "Check total", Some("delivered"))
                    })),
                );
            },
            cx,
        );
        let hidden = harness.read(|pane, _| pane.conversation.clone().unwrap());
        harness.update(|_, _, cx| {
            hidden.update(cx, |c, cx| c.set_draft_for_test("Check total", cx));
        });
        open_document_revision(&mut harness, revision_of_metadata(&meta42, 41));
        harness.wait_until(|pane, cx| {
            let shown = pane.conversation.as_ref();
            shown.is_some_and(|c| c.read(cx).stored.as_ref().is_some_and(Stored::live))
        });
        let holds = harness.read(|_, cx| hidden.read(cx).keep_for_eviction(cx));
        assert!(holds, "the draft is still there");

        harness.update(|pane, _, cx| {
            let shown = pane.conversation.clone().unwrap();
            shown.update(cx, |c, cx| c.send(cx));
        });
        harness.wait_until(|pane, cx| {
            let shown = pane.conversation.as_ref().unwrap().read(cx);
            let sent = shown.messages.last();
            sent.is_some_and(|m| m.delivery == Delivery::Stored)
                && drafts::get(&profile_id, &draft_key).is_none()
        });
        let holds = harness.read(|_, cx| hidden.read(cx).keep_for_eviction(cx));
        drop(hidden);
        harness.finish();
        assert!(!holds, "what was sent counts as a draft");
    }

    #[gpui::test]
    fn returning_to_earlier_document_revision_preserves_newer_draft_edit(
        cx: &mut gpui::TestAppContext,
    ) {
        let (mut harness, meta42, profile_id, draft_key, msg_path) =
            open_two_revision_document("doc-rev-draft-newer-edit-kept", |_, _| {}, cx);

        // Type "Check total" on rev 42.
        harness.update(|pane, _, cx| {
            let conv = pane.conversation.clone().expect("rev 42 conversation");
            conv.update(cx, |c, cx| c.set_draft_for_test("Check total", cx));
        });
        harness.wait_until(|_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|record| {
                matches!(
                    record.draft,
                    Some(DraftData::Discussion { ref text, ref revision_id, .. })
                        if text == "Check total" && revision_id.as_deref() == Some("42")
                )
            })
        });

        // Step to rev 41, verify restored text and origin, then edit to "Check total and VAT".
        let meta41 = revision_of_metadata(&meta42, 41);
        open_document_revision(&mut harness, meta41.clone());
        harness.wait_until(|pane, cx| {
            pane.conversation
                .as_ref()
                .is_some_and(|conv| conv.read(cx).stored.as_ref().is_some_and(Stored::live))
        });
        let (rev41_draft, rev41_origin) = harness.read(|pane, cx| {
            let conv = pane.conversation.as_ref().expect("rev 41 conversation");
            let c = conv.read(cx);
            (
                c.draft(cx).to_owned(),
                c.draft_revision.as_ref().and_then(|(id, _)| id.clone()),
            )
        });
        assert_eq!(rev41_draft, "Check total");
        assert_eq!(rev41_origin.as_deref(), Some("42"));

        harness.update(|pane, _, cx| {
            let conv = pane.conversation.clone().expect("rev 41 conversation");
            conv.update(cx, |c, cx| c.set_draft_for_test("Check total and VAT", cx));
        });
        harness.wait_until(|_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|record| {
                matches!(
                    record.draft,
                    Some(DraftData::Discussion { ref text, ref revision_id, .. })
                        if text == "Check total and VAT" && revision_id.as_deref() == Some("42")
                )
            })
        });

        // Step back to rev 42 and append " before release" to whatever its composer holds.
        open_document_revision(&mut harness, meta42);
        let before_edit_on_42 = harness.read(|pane, cx| {
            let conv = pane.conversation.as_ref().expect("rev 42 conversation");
            conv.read(cx).draft(cx).to_owned()
        });
        let appended = format!("{before_edit_on_42} before release");
        harness.update(|pane, _, cx| {
            let conv = pane.conversation.clone().expect("rev 42 conversation");
            conv.update(cx, |c, cx| c.set_draft_for_test(&appended, cx));
        });
        harness.wait_until(|_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|record| {
                matches!(
                    record.draft,
                    Some(DraftData::Discussion { ref text, .. }) if *text == appended
                )
            })
        });

        let (after_edit_text, after_edit_rev) =
            match drafts::get(&profile_id, &draft_key).and_then(|record| record.draft) {
                Some(DraftData::Discussion {
                    text, revision_id, ..
                }) => (Some(text), revision_id),
                _ => (None, None),
            };

        // Step to rev 41 once more and capture its composer text.
        open_document_revision(&mut harness, meta41);
        let final_on_41 = harness.read(|pane, cx| {
            let conv = pane.conversation.as_ref().expect("rev 41 conversation");
            conv.read(cx).draft(cx).to_owned()
        });

        let msg_post_count = harness
            .core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .count();
        harness.finish();

        assert_eq!(
            msg_post_count, 0,
            "no message POST expected in draft edit test"
        );
        assert_eq!(
            (
                before_edit_on_42.as_str(),
                after_edit_text.as_deref(),
                after_edit_rev.as_deref(),
                final_on_41.as_str(),
            ),
            (
                "Check total and VAT",
                Some("Check total and VAT before release"),
                Some("42"),
                "Check total and VAT before release",
            ),
            "returning to rev 42 showed stale text and overwrote rev 41's newer draft edit"
        );
    }

    #[gpui::test]
    fn two_active_windows_on_one_document_sync_draft_edits_and_sends(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let read_path = format!("{conv_base}/read");
        let core = FakeCore::start("conv-two-windows-sync");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.route(
            "POST",
            &read_path,
            FakeReply::ok(json!({ "read_through": 202, "unread": 0, "total": 2 })),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(
                    201,
                    true,
                    "Check total and VAT before release",
                    Some("delivered")
                )
            })),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(202, true, "Check total and VAT", Some("delivered"))
            })),
        );

        let (win1, mut vis1) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let (win2, mut vis2) = open_doc_conv(&core, DOC_ID, Some(("41", "rev #41")), cx);
        draw_window(&mut vis1);
        draw_window(&mut vis2);

        // Part 1: edit in window 1 (inserting mid-string to verify our own change
        // is a no-op that keeps the caret), then append in window 2 using whatever
        // window 2 actually shows.
        win1.update(&mut vis1, |c, _, cx| {
            c.set_draft_for_test("Check VAT", cx);
        })
        .unwrap();
        wait_until(&mut vis1, win1, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|record| {
                matches!(
                    record.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Check VAT"
                )
            })
        });
        win1.update(&mut vis1, |c, window, cx| {
            c.field.update(cx, |field, cx| {
                gpui::EntityInputHandler::replace_text_in_range(
                    field,
                    Some(6..6),
                    "total and ",
                    window,
                    cx,
                );
            });
        })
        .unwrap();
        wait_until(&mut vis1, win1, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|record| {
                matches!(
                    record.draft,
                    Some(DraftData::Discussion { ref text, ref revision_id, .. })
                        if text == "Check total and VAT" && revision_id.as_deref() == Some("42")
                )
            })
        });
        vis1.run_until_parked();
        let caret_after_own_edit = win1
            .update(&mut vis1, |c, window, cx| {
                c.field.update(cx, |field, cx| {
                    gpui::EntityInputHandler::selected_text_range(field, false, window, cx)
                        .map(|sel| sel.range)
                })
            })
            .unwrap();
        assert_eq!(
            caret_after_own_edit,
            Some(16..16),
            "typing window's own draft change must keep its caret in place"
        );
        vis2.run_until_parked();
        draw_window(&mut vis2);

        let before_append_win2 = win2
            .read_with(&vis2, |c, cx| c.draft(cx).to_owned())
            .unwrap();
        let appended = format!("{before_append_win2} before release");
        win2.update(&mut vis2, |c, _, cx| {
            c.set_draft_for_test(&appended, cx);
        })
        .unwrap();
        wait_until(&mut vis2, win2, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|record| {
                matches!(
                    record.draft,
                    Some(DraftData::Discussion { ref text, .. }) if *text == appended
                )
            })
        });
        let (after_append_text, after_append_rev) =
            match drafts::get(&profile_id, &draft_key).and_then(|record| record.draft) {
                Some(DraftData::Discussion {
                    text, revision_id, ..
                }) => (Some(text), revision_id),
                _ => (None, None),
            };
        vis1.run_until_parked();
        draw_window(&mut vis1);
        let after_append_win1 = win1
            .read_with(&vis1, |c, cx| c.draft(cx).to_owned())
            .unwrap();

        // Part 2: send in window 2, then inspect and attempt send in window 1 as-is.
        win2.update(&mut vis2, |c, _, cx| c.send(cx)).unwrap();
        wait_until(&mut vis2, win2, TEST_TIMEOUT, |c, _| {
            let settled = c
                .messages
                .last()
                .is_some_and(|m| m.delivery == Delivery::Stored);
            let store_cleared = drafts::get(&profile_id, &draft_key)
                .is_none_or(|record| record.draft.is_none() && record.outgoing.is_none());
            settled && store_cleared
        });
        vis1.run_until_parked();
        draw_window(&mut vis1);

        let (win1_after_send_draft, win1_after_send_can_send) = win1
            .read_with(&vis1, |c, cx| (c.draft(cx).to_owned(), c.can_send(cx)))
            .unwrap();
        win1.update(&mut vis1, |c, _, cx| c.send(cx)).unwrap();
        if win1_after_send_can_send {
            wait_until(&mut vis1, win1, TEST_TIMEOUT, |c, _| {
                c.messages
                    .last()
                    .is_some_and(|m| m.delivery == Delivery::Stored)
            });
        }

        let msg_posts: Vec<(Option<String>, Value)> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| {
                (
                    r.header("x-agent-interface-request-id").map(str::to_owned),
                    r.json(),
                )
            })
            .collect();
        close_doc_conv(win2, &mut vis2);
        close_doc_conv(win1, &mut vis1);
        drop(core);

        assert_eq!(
            (
                before_append_win2.as_str(),
                after_append_text.as_deref(),
                after_append_rev.as_deref(),
                after_append_win1.as_str(),
            ),
            (
                "Check total and VAT",
                Some("Check total and VAT before release"),
                Some("42"),
                "Check total and VAT before release",
            ),
            "second active window did not sync edit from first window and lost text on append"
        );
        assert!(
            win1_after_send_draft.is_empty(),
            "first window retained stale draft {win1_after_send_draft:?} after send in second window (can_send={win1_after_send_can_send}, POSTs={msg_posts:?})"
        );
        assert!(
            !win1_after_send_can_send,
            "Send should be unavailable in first window after second window sent"
        );
        assert_eq!(
            msg_posts.len(),
            1,
            "second active window allowed a duplicate send: {msg_posts:?}"
        );
    }

    fn doc_report_item(rev_id: u64, doc_id: &str) -> ReportItem {
        let meta: agent_interface_roster::views::DocumentMetadata = serde_json::from_value(
            doc_revision_payload(rev_id, doc_id, "Draft test doc", None, None, "<p>Body</p>"),
        )
        .expect("document metadata");
        ReportItem {
            id: meta.id,
            author: meta.author_name.clone(),
            author_id: Some(meta.author_id.clone()),
            registered: true,
            created_at: meta.created_at.clone(),
            conversation_id: None,
            content: ReportContent::Document(meta),
        }
    }

    fn open_record_doc_conv(
        core: &FakeCore,
        item: ReportItem,
        active: bool,
        cx: &mut gpui::TestAppContext,
    ) -> (WindowHandle<Conversation>, VisualTestContext) {
        let connection = core.connection();
        open_window(cx, move |window, cx| {
            let mut conv = Conversation::new(
                crate::desktop::agent_status::LiveAgents::default(),
                item,
                connection,
                Rc::new(RefCell::new(
                    crate::desktop::views::artifact_web::Surface::default(),
                )),
                Rc::new(Cell::new(true)),
                window,
                cx,
            );
            if active {
                conv.set_active(true, cx);
            }
            conv
        })
    }

    #[gpui::test]
    fn ime_cancelled_composition_preserves_other_panes_edit(cx: &mut gpui::TestAppContext) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let core = FakeCore::start("conv-ime-cancel");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );

        let (win_a, mut vis_a) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("41", "rev #41")), cx);

        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("Check total", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Check total"
                )
            })
        });
        vis_b.run_until_parked();

        // A selects the existing word "total" and starts composing over it:
        // uncommitted text stays local to A.
        win_a
            .update(&mut vis_a, |c, window, cx| {
                c.field.update(cx, |field, cx| {
                    gpui::EntityInputHandler::replace_and_mark_text_in_range(
                        field,
                        Some(6..11),
                        "tot",
                        None,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        vis_a.run_until_parked();
        vis_b.run_until_parked();

        let a_composing = win_a
            .read_with(&vis_a, |c, cx| c.field.read(cx).composing())
            .unwrap();
        let b_while_a_composes = win_b
            .read_with(&vis_b, |c, cx| c.draft(cx).to_owned())
            .unwrap();
        let stored_while_composing =
            match drafts::get(&profile_id, &draft_key).and_then(|r| r.draft) {
                Some(DraftData::Discussion { text, .. }) => Some(text),
                _ => None,
            };
        assert!(a_composing);
        assert_eq!(b_while_a_composes, "Check total");
        assert_eq!(stored_while_composing.as_deref(), Some("Check total"));

        // B edits while A is still composing.
        win_b
            .update(&mut vis_b, |c, _, cx| {
                c.set_draft_for_test("Check total and VAT", cx);
            })
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Check total and VAT"
                )
            })
        });
        vis_a.run_until_parked();

        // A cancels the composition by putting the selected word "total" back:
        // field text equals last_shared_text, so nothing is added to B's edit.
        win_a
            .update(&mut vis_a, |c, window, cx| {
                c.field.update(cx, |field, cx| {
                    gpui::EntityInputHandler::replace_text_in_range(
                        field, None, "total", window, cx,
                    );
                });
            })
            .unwrap();
        vis_a.run_until_parked();
        vis_b.run_until_parked();

        let a_after = win_a
            .read_with(&vis_a, |c, cx| c.draft(cx).to_owned())
            .unwrap();
        let b_after = win_b
            .read_with(&vis_b, |c, cx| c.draft(cx).to_owned())
            .unwrap();
        let stored_after = match drafts::get(&profile_id, &draft_key).and_then(|r| r.draft) {
            Some(DraftData::Discussion { text, .. }) => Some(text),
            _ => None,
        };
        close_doc_conv(win_b, &mut vis_b);
        close_doc_conv(win_a, &mut vis_a);
        drop(core);

        assert_eq!(a_after, "Check total and VAT");
        assert_eq!(b_after, "Check total and VAT");
        assert_eq!(stored_after.as_deref(), Some("Check total and VAT"));
    }

    #[gpui::test]
    fn ime_committed_word_in_middle_stays_in_place_when_only_picture_changes_elsewhere(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::io::Write;
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let core = FakeCore::start("conv-ime-middle-picture");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );

        let (win_a, mut vis_a) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("41", "rev #41")), cx);

        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("Check total", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Check total"
                )
            })
        });
        vis_b.run_until_parked();

        // A starts composing a word in the middle of "Check total" (after "Check ").
        win_a
            .update(&mut vis_a, |c, window, cx| {
                c.field.update(cx, |field, cx| {
                    gpui::EntityInputHandler::replace_and_mark_text_in_range(
                        field,
                        Some(6..6),
                        "gr",
                        None,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        vis_a.run_until_parked();

        // While A composes, B adds only a picture (store text stays "Check total").
        let mut file = tempfile::Builder::new()
            .suffix(".png")
            .tempfile()
            .expect("temp png");
        file.write_all(&tiny_png_bytes()).unwrap();
        file.flush().unwrap();
        win_b
            .update(&mut vis_b, |c, _, cx| {
                c.attach(vec![images::Source::File(file.path().to_path_buf())], cx);
            })
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.loading_images == 0 && c.draft_images.len() == 1
        });
        let label = win_b
            .read_with(&vis_b, |c, _| c.draft_images[0].label.clone())
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion {
                        ref text,
                        ref dropped_images,
                        ..
                    }) if text == "Check total" && dropped_images == &vec![label.clone()]
                )
            })
        });
        vis_a.run_until_parked();

        // A commits "gross ": because only the picture changed in the store,
        // "gross " stays in the middle and B's picture metadata is preserved.
        win_a
            .update(&mut vis_a, |c, window, cx| {
                c.field.update(cx, |field, cx| {
                    gpui::EntityInputHandler::replace_text_in_range(
                        field, None, "gross ", window, cx,
                    );
                });
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Check gross total"
                )
            })
        });
        vis_a.run_until_parked();
        vis_b.run_until_parked();

        let (a_after, a_dropped) = win_a
            .read_with(&vis_a, |c, cx| {
                (c.draft(cx).to_owned(), c.restored_dropped_images.clone())
            })
            .unwrap();
        let b_after = win_b
            .read_with(&vis_b, |c, cx| c.draft(cx).to_owned())
            .unwrap();
        let stored_after = match drafts::get(&profile_id, &draft_key).and_then(|r| r.draft) {
            Some(DraftData::Discussion {
                text,
                dropped_images,
                ..
            }) => Some((text, dropped_images)),
            _ => None,
        };
        close_doc_conv(win_b, &mut vis_b);
        close_doc_conv(win_a, &mut vis_a);
        drop(core);

        assert_eq!(a_after, "Check gross total");
        assert_eq!(b_after, "Check gross total");
        assert_eq!(a_dropped, vec![label.clone()]);
        assert_eq!(
            stored_after,
            Some(("Check gross total".into(), vec![label]))
        );
    }

    #[gpui::test]
    fn ime_committed_word_after_other_pane_send_keeps_only_new_word(cx: &mut gpui::TestAppContext) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-ime-commit-after-send");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(311, true, "あ", Some("delivered"))
            })),
        );

        let (win_a, mut vis_a) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("41", "rev #41")), cx);

        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("あ", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(
                |r| matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "あ"),
            )
        });
        vis_b.run_until_parked();

        // A composes at 0..0 (UTF-16) ahead of "あ"; B does not see the
        // uncommitted text and sends "あ".
        win_a
            .update(&mut vis_a, |c, window, cx| {
                c.field.update(cx, |field, cx| {
                    gpui::EntityInputHandler::replace_and_mark_text_in_range(
                        field,
                        Some(0..0),
                        "あ",
                        None,
                        window,
                        cx,
                    );
                });
            })
            .unwrap();
        vis_a.run_until_parked();
        vis_b.run_until_parked();

        win_b.update(&mut vis_b, |c, _, cx| c.send(cx)).unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            let settled = c
                .messages
                .last()
                .is_some_and(|m| m.delivery == Delivery::Stored);
            let cleared = drafts::get(&profile_id, &draft_key)
                .is_none_or(|r| r.draft.is_none() && r.outgoing.is_none());
            settled && cleared
        });
        vis_a.run_until_parked();

        // A commits "あい" (field holds "あいあ"): marked range yields "あい"
        // rather than a text diff's ambiguous "いあ".
        win_a
            .update(&mut vis_a, |c, window, cx| {
                c.field.update(cx, |field, cx| {
                    gpui::EntityInputHandler::replace_text_in_range(
                        field, None, "あい", window, cx,
                    );
                });
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "あい")
            })
        });
        vis_a.run_until_parked();
        vis_b.run_until_parked();

        let a_after = win_a
            .read_with(&vis_a, |c, cx| c.draft(cx).to_owned())
            .unwrap();
        let b_after = win_b
            .read_with(&vis_b, |c, cx| c.draft(cx).to_owned())
            .unwrap();
        let posts: Vec<Value> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| r.json())
            .collect();
        close_doc_conv(win_b, &mut vis_b);
        close_doc_conv(win_a, &mut vis_a);
        drop(core);

        assert_eq!(a_after, "あい");
        assert_eq!(b_after, "あい");
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["text"], json!("あ"));
    }

    #[gpui::test]
    fn waiting_send_empties_the_other_pane_and_posts_once(cx: &mut gpui::TestAppContext) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-waiting-send-other-pane");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(321, true, "Verify total", Some("delivered"))
            })),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(322, true, "Verify total", Some("delivered"))
            })),
        );

        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        win_b
            .update(&mut vis_b, |c, _, cx| {
                c.set_draft_for_test("Verify total", cx);
            })
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Verify total"
                )
            })
        });

        // Open A while its first GET is still held in flight (`supported == None`).
        let (win_a, mut vis_a) =
            open_record_doc_conv(&core, doc_report_item(42, DOC_ID), false, cx);
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.active = true;
                c.stored.as_mut().expect("stored").reading = true;
                assert_eq!(c.draft(cx), "Verify total");
                c.send(cx);
                assert_eq!(c.messages.len(), 1);
                assert!(c.messages[0].via.is_none());
                assert_eq!(c.messages[0].delivery, Delivery::Sending);
            })
            .unwrap();
        // Draft moves out of the shared draft slot at Enter, emptying the other pane's field.
        assert!(
            drafts::get(&profile_id, &draft_key).is_none_or(|r| r.draft.is_none()),
            "waiting send must move the text out of the shared draft at Enter"
        );
        vis_b.run_until_parked();
        win_b
            .read_with(&vis_b, |c, cx| {
                assert_eq!(c.draft(cx), "", "other pane's field must empty at Enter");
            })
            .unwrap();

        // B trying to send now posts nothing.
        win_b.update(&mut vis_b, |c, _, cx| c.send(cx)).unwrap();
        vis_b.run_until_parked();

        // Release A's first GET: A promotes its waiting entry and posts once.
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.stored.as_mut().expect("stored").reading = false;
                c.refresh(cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(Stored::live)
                && c.messages[0].delivery == Delivery::Stored
        });

        let a_delivery = win_a
            .read_with(&vis_a, |c, _| c.messages[0].delivery.clone())
            .unwrap();
        let posts: Vec<Value> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| r.json())
            .collect();
        close_doc_conv(win_a, &mut vis_a);
        close_doc_conv(win_b, &mut vis_b);
        drop(core);

        assert_eq!(a_delivery, Delivery::Stored);
        assert_eq!(posts.len(), 1, "waiting send posted a duplicate: {posts:?}");
        assert_eq!(posts[0]["text"], json!("Verify total"));
    }

    #[gpui::test]
    fn waiting_send_posts_and_keeps_newer_draft_typed_in_same_pane(cx: &mut gpui::TestAppContext) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-waiting-send-type-two");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(331, true, "one", Some("delivered"))
            })),
        );

        let (win_a, mut vis_a) =
            open_record_doc_conv(&core, doc_report_item(42, DOC_ID), false, cx);
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.active = true;
                c.stored.as_mut().expect("stored").reading = true;
                c.set_draft_for_test("one", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "one")
            })
        });

        // Send "one" while GET is still held, then immediately type "two" in the same pane.
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.send(cx);
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].delivery, Delivery::Sending);
            })
            .unwrap();
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("two", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "two")
            })
        });

        // Release GET: "one" must post and "two" must stay the draft.
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.stored.as_mut().expect("stored").reading = false;
                c.refresh(cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |c, _| {
            c.messages[0].delivery == Delivery::Stored
        });
        vis_a.run_until_parked();

        let draft_after = win_a
            .read_with(&vis_a, |c, cx| c.draft(cx).to_owned())
            .unwrap();
        let stored_after = match drafts::get(&profile_id, &draft_key).and_then(|r| r.draft) {
            Some(DraftData::Discussion { text, .. }) => Some(text),
            _ => None,
        };
        let posts: Vec<Value> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| r.json())
            .collect();
        close_doc_conv(win_a, &mut vis_a);
        drop(core);

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["text"], json!("one"));
        assert_eq!(draft_after, "two");
        assert_eq!(stored_after.as_deref(), Some("two"));
    }

    #[gpui::test]
    fn waiting_send_survives_close_after_newer_draft_is_typed(cx: &mut gpui::TestAppContext) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let core = FakeCore::start("conv-waiting-send-lost-on-close");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );

        let (win_a, mut vis_a) =
            open_record_doc_conv(&core, doc_report_item(42, DOC_ID), false, cx);
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.active = true;
                c.open = true;
                c.stored.as_mut().expect("stored").reading = true;
                c.set_draft_for_test("one", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "one")
            })
        });

        // Send "one" while first GET is still held, confirm it is visible as a row,
        // then type "two" in the same pane before closing.
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.send(cx);
            })
            .unwrap();
        draw_window(&mut vis_a);
        win_a
            .read_with(&vis_a, |c, _| {
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].text, "one");
                assert_eq!(c.messages[0].delivery, Delivery::Sending);
                assert!(
                    c.thread
                        .rows
                        .iter()
                        .any(|row| row.key == thread::Key::Local(0)),
                    "\"one\" must be visible as a row before closing"
                );
            })
            .unwrap();

        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("two", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "two")
            })
        });
        draw_window(&mut vis_a);

        // Close pane, reload profile from disk, and open a new pane on the same document.
        close_doc_conv(win_a, &mut vis_a);
        drafts::reload_profile_for_test(&profile_id);

        let (win_b, mut vis_b) = open_record_doc_conv(&core, doc_report_item(42, DOC_ID), true, cx);
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(Stored::live)
        });
        win_b
            .update(&mut vis_b, |c, _, _| {
                c.open = true;
            })
            .unwrap();
        draw_window(&mut vis_b);

        let (draft_after, messages_after) = win_b
            .read_with(&vis_b, |c, cx| {
                (
                    c.draft(cx).to_owned(),
                    c.messages
                        .iter()
                        .map(|m| (m.text.clone(), m.delivery.clone()))
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap();
        close_doc_conv(win_b, &mut vis_b);
        drop(core);

        assert_eq!(draft_after, "two");
        assert!(
            messages_after
                .iter()
                .any(|(text, delivery)| text == "one" && matches!(delivery, Delivery::NotSent(_))),
            "expected \"one\" to survive close as NotSent alongside draft \"two\", got {messages_after:?}"
        );
    }

    #[gpui::test]
    fn unposted_not_sent_survives_close_after_newer_draft_is_typed(cx: &mut gpui::TestAppContext) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let core = FakeCore::start("conv-unposted-not-sent-lost-on-close");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.enqueue("GET", &conv_path, FakeReply::raw(503, "{}"));
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );

        let (win_a, mut vis_a) =
            open_record_doc_conv(&core, doc_report_item(42, DOC_ID), false, cx);
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.active = true;
                c.open = true;
                c.stored.as_mut().expect("stored").reading = true;
                c.set_draft_for_test("one", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "one")
            })
        });

        // Send "one" while first GET is held, then let the first GET fail so
        // route_waiting marks "one" NotSent without ever posting.
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.send(cx);
                c.stored.as_mut().expect("stored").reading = false;
                c.refresh(cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |c, _| {
            c.messages
                .first()
                .is_some_and(|m| matches!(m.delivery, Delivery::NotSent(_)))
        });
        draw_window(&mut vis_a);
        win_a
            .read_with(&vis_a, |c, _| {
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].text, "one");
                assert_eq!(c.messages[0].via, None);
                assert!(matches!(c.messages[0].delivery, Delivery::NotSent(_)));
                assert!(
                    c.thread
                        .rows
                        .iter()
                        .any(|row| row.key == thread::Key::Local(0)),
                    "\"one\" must be visible as a NotSent row before closing"
                );
            })
            .unwrap();
        assert!(
            core.requests().iter().all(|r| r.method != "POST"),
            "unreachable first GET must never post"
        );

        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("two", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "two")
            })
        });
        draw_window(&mut vis_a);

        // Close pane, reload profile from disk, and open a new pane on the same document.
        close_doc_conv(win_a, &mut vis_a);
        drafts::reload_profile_for_test(&profile_id);

        let (win_b, mut vis_b) = open_record_doc_conv(&core, doc_report_item(42, DOC_ID), true, cx);
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(Stored::live)
        });
        win_b
            .update(&mut vis_b, |c, _, _| {
                c.open = true;
            })
            .unwrap();
        draw_window(&mut vis_b);

        let (draft_after, messages_after) = win_b
            .read_with(&vis_b, |c, cx| {
                (
                    c.draft(cx).to_owned(),
                    c.messages
                        .iter()
                        .map(|m| (m.text.clone(), m.delivery.clone()))
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap();
        close_doc_conv(win_b, &mut vis_b);
        drop(core);

        assert_eq!(draft_after, "two");
        assert!(
            messages_after
                .iter()
                .any(|(text, delivery)| text == "one" && matches!(delivery, Delivery::NotSent(_))),
            "expected unposted NotSent \"one\" to survive close alongside draft \"two\", got {messages_after:?}"
        );
    }

    #[gpui::test]
    fn waiting_send_posts_once_and_keeps_text_typed_after_it(cx: &mut gpui::TestAppContext) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-waiting-send-other-retype-retry");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(335, true, "one", Some("delivered"))
            })),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(336, true, "one", Some("delivered"))
            })),
        );

        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        win_b
            .update(&mut vis_b, |c, _, cx| {
                c.set_draft_for_test("one", cx);
            })
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "one")
            })
        });

        // A opens with its first GET held and sends "one".
        let (win_a, mut vis_a) =
            open_record_doc_conv(&core, doc_report_item(42, DOC_ID), false, cx);
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.active = true;
                c.stored.as_mut().expect("stored").reading = true;
                assert_eq!(c.draft(cx), "one");
                c.send(cx);
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].delivery, Delivery::Sending);
            })
            .unwrap();

        // B's field empties at Enter, so B pressing Send posts nothing.
        vis_b.run_until_parked();
        win_b
            .update(&mut vis_b, |c, _, cx| {
                assert_eq!(c.draft(cx), "", "other pane's field must empty at Enter");
                c.send(cx);
            })
            .unwrap();
        vis_b.run_until_parked();
        vis_a.run_until_parked();

        // A types "two" while "one" is still waiting.
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("two", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "two")
            })
        });

        // Release A's GET: "one" posts once, and "two" stays intact in composer and store.
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.stored.as_mut().expect("stored").reading = false;
                c.refresh(cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(Stored::live)
                && c.messages[0].delivery == Delivery::Stored
        });
        vis_a.run_until_parked();

        let draft_after = win_a
            .read_with(&vis_a, |c, cx| c.draft(cx).to_owned())
            .unwrap();
        let stored_after = match drafts::get(&profile_id, &draft_key).and_then(|r| r.draft) {
            Some(DraftData::Discussion { text, .. }) => Some(text),
            _ => None,
        };
        let posts: Vec<Value> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| r.json())
            .collect();
        close_doc_conv(win_a, &mut vis_a);
        close_doc_conv(win_b, &mut vis_b);
        drop(core);

        assert_eq!(posts.len(), 1, "expected exactly one POST: {posts:?}");
        assert_eq!(posts[0]["text"], json!("one"));
        assert_eq!(draft_after, "two");
        assert_eq!(stored_after.as_deref(), Some("two"));
    }

    #[gpui::test]
    fn refused_message_can_be_retried_after_draft_gen_consumed(cx: &mut gpui::TestAppContext) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-refused-retry-consumed-gen");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::refused(429, "rate_limited", "Too many messages."),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(361, true, "Retry me", Some("delivered"))
            })),
        );

        let (win, mut vis) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        win.update(&mut vis, |c, _, cx| {
            c.set_draft_for_test("Retry me", cx);
        })
        .unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Retry me"
                )
            })
        });

        win.update(&mut vis, |c, _, cx| c.send(cx)).unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |c, _| {
            c.messages
                .first()
                .is_some_and(|m| matches!(m.delivery, Delivery::NotSent(_)))
        });

        // Retry after the first send cleared the draft and Core refused the POST.
        win.update(&mut vis, |c, _, cx| c.retry(0, cx)).unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |c, _| {
            c.messages
                .first()
                .is_some_and(|m| m.delivery == Delivery::Stored)
        });

        let posts: Vec<(Option<String>, Value)> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| {
                (
                    r.header("x-agent-interface-request-id").map(str::to_owned),
                    r.json(),
                )
            })
            .collect();
        close_doc_conv(win, &mut vis);
        drop(core);

        assert_eq!(
            posts.len(),
            2,
            "expected initial POST + retry POST: {posts:?}"
        );
        assert_eq!(posts[0].1["text"], json!("Retry me"));
        assert_eq!(posts[1].1["text"], json!("Retry me"));
        assert_ne!(
            posts[0].0, posts[1].0,
            "refused retry must rotate request ID"
        );
    }

    #[gpui::test]
    fn failed_mark_outgoing_row_keeps_original_recipient_on_retry(cx: &mut gpui::TestAppContext) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-failed-mark-keeps-recipient");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        let mut page = conversation_page(vec![], None, None);
        page["responsible"]["status"] = json!("retired");
        page["participants"] = json!([
            {
                "agent_id": "019a7b201f007a528b136c4d2e9f0a11",
                "name": "alice",
                "status": "active",
                "responsible": false
            },
            {
                "agent_id": "019a7b201f007a528b136c4d2e9f0a22",
                "name": "bob",
                "status": "active",
                "responsible": false
            }
        ]);
        core.route("GET", &conv_path, FakeReply::ok(page));
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(371, true, "For Alice", Some("delivered"))
            })),
        );

        let (win, mut vis) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        win.update(&mut vis, |c, _, cx| {
            assert!(c.needs_recipient());
            c.recipient = Some("alice".into());
            c.set_draft_for_test("For Alice", cx);
        })
        .unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "For Alice"
                )
            })
        });

        // Hold the outgoing slot with another window's in-flight send so mark_outgoing fails.
        let blocker_id = format!(
            "{:012x}70008000000000000001",
            drafts::now_ms().saturating_sub(1_000)
        );
        drafts::mark_outgoing(
            &profile_id,
            &draft_key,
            Outgoing {
                request_id: blocker_id.clone(),
                origin: Origin::from_identity(core.connection().identity()),
                was_uncertain: false,
                replay_conflicted: false,
                refused_reason: None,
                payload: OutgoingPayload::StoredConversation {
                    artifact_kind: Kind::Document,
                    artifact_id: DOC_ID.into(),
                    text: "Earlier".into(),
                    recipient: Some("alice".into()),
                    anchor: None,
                    anchor_label: None,
                    attachments: Vec::new(),
                    uploaded_image_labels: Vec::new(),
                    dropped_images: Vec::new(),
                },
            },
        )
        .expect("mark blocker outgoing");

        win.update(&mut vis, |c, _, cx| {
            c.send(cx);
            assert_eq!(c.messages.len(), 1);
            assert_eq!(c.messages[0].via, Some(Via::Stored));
            assert_eq!(c.messages[0].recipient.as_deref(), Some("alice"));
            assert!(matches!(c.messages[0].delivery, Delivery::NotSent(_)));
        })
        .unwrap();

        // Blocker settles; user switches the composer's recipient to "bob" and retries.
        drafts::settle_accepted_on_worker(&profile_id, &draft_key, &blocker_id, &[]);
        win.update(&mut vis, |c, _, cx| {
            c.recipient = Some("bob".into());
            c.retry(0, cx);
        })
        .unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |c, _| {
            c.messages[0].delivery == Delivery::Stored
        });

        let posts: Vec<Value> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| r.json())
            .collect();
        close_doc_conv(win, &mut vis);
        drop(core);

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["text"], json!("For Alice"));
        assert_eq!(
            posts[0]["recipient"],
            json!("alice"),
            "retry after failed mark_outgoing switched recipients: {posts:?}"
        );
    }

    #[gpui::test]
    fn closing_pane_during_image_upload_hides_waiting_row_until_upload_fails(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::io::Write;
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let upload_path = format!("{conv_base}/attachments");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-waiting-close-during-upload");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &upload_path,
            FakeReply::refused(400, "too_large", "Image refused."),
        );

        let (win_a, mut vis_a) = open_record_doc_conv(&core, doc_report_item(42, DOC_ID), true, cx);
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(Stored::live)
        });
        let mut file = tempfile::Builder::new()
            .suffix(".png")
            .tempfile()
            .expect("temp png");
        file.write_all(&tiny_png_bytes()).unwrap();
        file.flush().unwrap();
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.attach(vec![images::Source::File(file.path().to_path_buf())], cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |c, _| {
            c.loading_images == 0 && c.draft_images.len() == 1
        });
        let weak_a = win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("With picture", cx);
                cx.entity().downgrade()
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "With picture"
                )
            })
        });

        // Send starts the upload worker without running it yet, then close pane A's window.
        let first_id = win_a
            .update(&mut vis_a, |c, _, cx| {
                c.send(cx);
                assert_eq!(c.messages.len(), 1);
                assert!(c.messages[0].waiting_worker_active());
                c.messages[0].request_id.clone()
            })
            .unwrap();
        win_a
            .update(&mut vis_a, |_, window, _| window.remove_window())
            .unwrap();
        drop(vis_a);
        assert!(
            weak_a.upgrade().is_none(),
            "pane A must be released before pane B opens"
        );

        // Open pane B while the upload worker is still pending: no waiting row is shown.
        let (win_b, mut vis_b) = open_record_doc_conv(&core, doc_report_item(42, DOC_ID), true, cx);
        win_b
            .read_with(&vis_b, |c, _| {
                assert!(
                    c.messages.is_empty(),
                    "pane B must not show waiting row while upload worker holds it (count={})",
                    c.messages.len()
                );
            })
            .unwrap();
        assert!(drafts::unowned_waiting(&profile_id, &draft_key).is_empty());

        // Let the upload worker run and fail: worker releases ownership and raises Changed,
        // so pane B shows the row once as NotSent without any message POST.
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.messages.len() == 1
        });
        win_b.update(&mut vis_b, |c, _, _| c.open = true).unwrap();
        draw_window(&mut vis_b);
        cx.update(drafts::notify_changed);
        vis_b.run_until_parked();

        win_b
            .read_with(&vis_b, |c, _| {
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].request_id, first_id);
                assert_eq!(c.messages[0].text, "With picture");
                assert_eq!(
                    c.messages[0].delivery,
                    Delivery::NotSent(drafts::WAITING_NOT_SENT_REASON.into())
                );
                assert!(c.messages[0].waiting_entry);
            })
            .unwrap();
        let recorded = core.requests();
        assert_eq!(
            recorded
                .iter()
                .filter(|r| r.method == "POST" && r.path == upload_path)
                .count(),
            1
        );
        assert!(
            recorded
                .iter()
                .all(|r| !(r.method == "POST" && r.path == msg_path)),
            "failed upload must never post message"
        );
        close_doc_conv(win_b, &mut vis_b);
        drop(core);
    }

    #[gpui::test]
    fn two_waiting_messages_post_first_and_keep_second_not_sent_in_store(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-two-waiting-order");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(371, true, "First waiting", Some("delivered"))
            })),
        );

        let (win, mut vis) = open_record_doc_conv(&core, doc_report_item(42, DOC_ID), false, cx);
        win.update(&mut vis, |c, _, cx| {
            c.active = true;
            c.open = true;
            c.stored.as_mut().expect("stored").reading = true;
            c.set_draft_for_test("First waiting", cx);
        })
        .unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "First waiting"
                )
            })
        });
        let first_id = win
            .update(&mut vis, |c, _, cx| {
                c.send(cx);
                c.messages[0].request_id.clone()
            })
            .unwrap();

        win.update(&mut vis, |c, _, cx| {
            c.set_draft_for_test("Second waiting", cx);
        })
        .unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Second waiting"
                )
            })
        });
        let second_id = win
            .update(&mut vis, |c, _, cx| {
                c.send(cx);
                assert_eq!(c.messages.len(), 2);
                assert_eq!(c.messages[0].delivery, Delivery::Sending);
                assert_eq!(c.messages[1].delivery, Delivery::Sending);
                c.messages[1].request_id.clone()
            })
            .unwrap();

        // Release first GET: route_waiting sends the first and marks the second NotSent.
        win.update(&mut vis, |c, _, cx| {
            c.stored.as_mut().expect("stored").reading = false;
            c.refresh(cx);
        })
        .unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |c, _| {
            c.messages[0].delivery == Delivery::Stored
        });
        vis.run_until_parked();

        win.read_with(&vis, |c, _| {
            assert_eq!(c.messages[0].delivery, Delivery::Stored);
            assert!(
                matches!(c.messages[1].delivery, Delivery::NotSent(_)),
                "second waiting row should be NotSent, got {:?}",
                c.messages[1].delivery
            );
            assert!(c.messages[1].waiting_entry);
        })
        .unwrap();

        let posts: Vec<(Option<String>, Value)> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| {
                (
                    r.header("x-agent-interface-request-id").map(str::to_owned),
                    r.json(),
                )
            })
            .collect();
        close_doc_conv(win, &mut vis);
        drafts::reload_profile_for_test(&profile_id);
        let remaining = drafts::unowned_waiting(&profile_id, &draft_key);
        drop(core);

        assert_eq!(
            posts.len(),
            1,
            "only the first waiting row must post: {posts:?}"
        );
        assert_eq!(posts[0].0.as_deref(), Some(first_id.as_str()));
        assert_eq!(posts[0].1["text"], json!("First waiting"));
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].0, second_id);
    }

    #[gpui::test]
    fn reopened_waiting_send_does_not_auto_post_and_retries_once_with_original_id(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-waiting-reopen-retry");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(401, true, "Send on retry", Some("delivered"))
            })),
        );

        let (win_a, mut vis_a) =
            open_record_doc_conv(&core, doc_report_item(42, DOC_ID), false, cx);
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.active = true;
                c.open = true;
                c.stored.as_mut().expect("stored").reading = true;
                c.set_draft_for_test("Send on retry", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Send on retry"
                )
            })
        });
        let first_id = win_a
            .update(&mut vis_a, |c, _, cx| {
                c.send(cx);
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].delivery, Delivery::Sending);
                assert!(c.messages[0].waiting_entry);
                c.messages[0].request_id.clone()
            })
            .unwrap();
        close_doc_conv(win_a, &mut vis_a);
        drafts::reload_profile_for_test(&profile_id);

        // Reopen with Core answering: no POST may happen without an explicit Retry.
        let (win_b, mut vis_b) = open_record_doc_conv(&core, doc_report_item(42, DOC_ID), true, cx);
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(Stored::live)
        });
        win_b.update(&mut vis_b, |c, _, _| c.open = true).unwrap();
        draw_window(&mut vis_b);
        assert!(
            core.requests()
                .iter()
                .all(|r| !(r.method == "POST" && r.path == msg_path)),
            "reopened waiting send must not auto-post when Core answers"
        );
        win_b
            .read_with(&vis_b, |c, _| {
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].request_id, first_id);
                assert_eq!(c.messages[0].text, "Send on retry");
                assert!(c.messages[0].via.is_none());
                assert!(c.messages[0].waiting_entry);
                assert_eq!(
                    c.messages[0].delivery,
                    Delivery::NotSent(drafts::WAITING_NOT_SENT_REASON.into())
                );
            })
            .unwrap();

        // Explicit Retry posts once under the first pane's request ID.
        win_b.update(&mut vis_b, |c, _, cx| c.retry(0, cx)).unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.messages[0].delivery == Delivery::Stored
        });

        let posts: Vec<(Option<String>, Value)> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| {
                (
                    r.header("x-agent-interface-request-id").map(str::to_owned),
                    r.json(),
                )
            })
            .collect();
        close_doc_conv(win_b, &mut vis_b);
        assert!(drafts::unowned_waiting(&profile_id, &draft_key).is_empty());
        drop(core);

        assert_eq!(posts.len(), 1, "retry must post exactly once: {posts:?}");
        assert_eq!(posts[0].0.as_deref(), Some(first_id.as_str()));
        assert_eq!(posts[0].1["text"], json!("Send on retry"));
    }

    #[gpui::test]
    fn waiting_send_stays_hidden_in_second_pane_until_first_window_closes(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let core = FakeCore::start("conv-waiting-two-panes");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );

        // Keep the second pane open the entire time.
        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        win_b.update(&mut vis_b, |c, _, _| c.open = true).unwrap();
        draw_window(&mut vis_b);

        let (win_a, mut vis_a) =
            open_record_doc_conv(&core, doc_report_item(42, DOC_ID), false, cx);
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.active = true;
                c.open = true;
                c.stored.as_mut().expect("stored").reading = true;
                c.set_draft_for_test("Waiting in A", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Waiting in A"
                )
            })
        });
        let first_id = win_a
            .update(&mut vis_a, |c, _, cx| {
                c.send(cx);
                c.messages[0].request_id.clone()
            })
            .unwrap();

        // While the first pane lives (even if hidden), the second pane does not show the row.
        vis_b.run_until_parked();
        draw_window(&mut vis_b);
        win_b
            .read_with(&vis_b, |c, _| {
                assert!(
                    c.messages.is_empty(),
                    "second pane showed waiting row while first pane lived"
                );
            })
            .unwrap();
        win_a
            .update(&mut vis_a, |c, _, cx| c.set_active(false, cx))
            .unwrap();
        vis_b.run_until_parked();
        win_b
            .read_with(&vis_b, |c, _| {
                assert!(
                    c.messages.is_empty(),
                    "hiding first pane must not release its waiting row"
                );
            })
            .unwrap();

        // Closing the first pane's window releases ownership and shows the row once in pane B.
        close_window(&mut vis_a, win_a);
        drop(vis_a);
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.messages.len() == 1
        });
        draw_window(&mut vis_b);
        // A second Changed notification must not duplicate the restored row.
        cx.update(drafts::notify_changed);
        vis_b.run_until_parked();
        draw_window(&mut vis_b);

        win_b
            .read_with(&vis_b, |c, _| {
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].request_id, first_id);
                assert_eq!(c.messages[0].text, "Waiting in A");
                assert_eq!(
                    c.messages[0].delivery,
                    Delivery::NotSent(drafts::WAITING_NOT_SENT_REASON.into())
                );
                assert_eq!(
                    c.thread
                        .rows
                        .iter()
                        .filter(|row| row.key == thread::Key::Local(0))
                        .count(),
                    1
                );
            })
            .unwrap();
        close_doc_conv(win_b, &mut vis_b);
        drop(core);
    }

    #[gpui::test]
    fn discard_and_edit_remove_waiting_entry_from_file_and_edit_respects_newer_draft(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let core = FakeCore::start("conv-waiting-discard-edit");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );

        let (win_a, mut vis_a) =
            open_record_doc_conv(&core, doc_report_item(42, DOC_ID), false, cx);
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.active = true;
                c.open = true;
                c.stored.as_mut().expect("stored").reading = true;
                c.set_draft_for_test("First waiting", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "First waiting"
                )
            })
        });
        let id1 = win_a
            .update(&mut vis_a, |c, _, cx| {
                c.send(cx);
                c.messages[0].request_id.clone()
            })
            .unwrap();
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("Second waiting", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Second waiting"
                )
            })
        });
        let id2 = win_a
            .update(&mut vis_a, |c, _, cx| {
                c.send(cx);
                c.messages[1].request_id.clone()
            })
            .unwrap();
        close_doc_conv(win_a, &mut vis_a);
        drafts::reload_profile_for_test(&profile_id);

        let file_path =
            drafts::profile_file_path_for_test(&profile_id).expect("profile drafts file path");
        let (win_b, mut vis_b) = open_record_doc_conv(&core, doc_report_item(42, DOC_ID), true, cx);
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(Stored::live) && c.messages.len() == 2
        });
        let (idx1, idx2) = win_b
            .update(&mut vis_b, |c, _, _| {
                c.open = true;
                let idx1 = c
                    .messages
                    .iter()
                    .position(|m| m.request_id == id1)
                    .expect("first waiting row");
                let idx2 = c
                    .messages
                    .iter()
                    .position(|m| m.request_id == id2)
                    .expect("second waiting row");
                (idx1, idx2)
            })
            .unwrap();

        // Edit with a newer draft present changes neither the draft nor the waiting entries.
        win_b
            .update(&mut vis_b, |c, _, cx| {
                c.set_draft_for_test("Newer draft", cx);
            })
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Newer draft"
                )
            })
        });
        win_b
            .update(&mut vis_b, |c, window, cx| {
                c.edit(idx1, window, cx);
                assert_eq!(c.draft(cx), "Newer draft");
                assert!(c.messages[idx1].waiting_entry);
                assert!(matches!(c.messages[idx1].delivery, Delivery::NotSent(_)));
            })
            .unwrap();
        drafts::reload_profile_for_test(&profile_id);
        assert!(drafts::get(&profile_id, &draft_key).is_some_and(|r| {
            matches!(
                r.draft,
                Some(DraftData::Discussion { ref text, .. }) if text == "Newer draft"
            )
        }));
        let still_waiting: Vec<String> = drafts::unowned_waiting(&profile_id, &draft_key)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(still_waiting.len(), 2);
        assert!(still_waiting.contains(&id1));
        assert!(still_waiting.contains(&id2));

        // Clear the newer draft, then Discard removes id1 from the drafts file on disk.
        win_b
            .update(&mut vis_b, |c, _, cx| {
                c.set_draft_for_test("", cx);
            })
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_none_or(|r| r.draft.is_none())
        });
        win_b
            .update(&mut vis_b, |c, _, cx| c.discard_not_sent(idx1, cx))
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |_, _| {
            std::fs::read_to_string(&file_path)
                .is_ok_and(|raw| !raw.contains(&id1) && raw.contains(&id2))
        });
        drafts::reload_profile_for_test(&profile_id);
        let after_discard: Vec<String> = drafts::unowned_waiting(&profile_id, &draft_key)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(after_discard, vec![id2.clone()]);

        // Edit removes id2 from the drafts file on disk and puts its text into the draft.
        win_b
            .update(&mut vis_b, |c, window, cx| c.edit(idx2, window, cx))
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |_, _| {
            std::fs::read_to_string(&file_path)
                .is_ok_and(|raw| !raw.contains(&id2) && raw.contains("Second waiting"))
        });
        win_b
            .read_with(&vis_b, |c, cx| {
                assert_eq!(c.draft(cx), "Second waiting");
                assert_eq!(c.messages[idx2].delivery, Delivery::Moved);
                assert!(!c.messages[idx2].waiting_entry);
            })
            .unwrap();
        drafts::reload_profile_for_test(&profile_id);
        assert!(drafts::unowned_waiting(&profile_id, &draft_key).is_empty());
        assert!(drafts::get(&profile_id, &draft_key).is_some_and(|r| {
            matches!(
                r.draft,
                Some(DraftData::Discussion { ref text, .. }) if text == "Second waiting"
            )
        }));
        close_doc_conv(win_b, &mut vis_b);
        drop(core);
    }

    #[gpui::test]
    fn crash_between_promote_waiting_and_post_restores_unconfirmed_and_retry_deduplicates_stored_entry(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-promote-crash-reopen");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        let identity = core.connection().identity().clone();
        let stored_entry = entry_json(501, true, "Arrived before crash", Some("delivered"));
        // The page read on reopening already holds entry 501, and Retry under the
        // same request ID returns that same recorded entry.
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![stored_entry.clone()], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": stored_entry
            })),
        );

        let req_id = uuid::Uuid::now_v7().simple().to_string();
        let origin = Origin::from_identity(&identity);
        let payload = OutgoingPayload::StoredConversation {
            artifact_kind: Kind::Document,
            artifact_id: DOC_ID.into(),
            text: "Arrived before crash".into(),
            recipient: None,
            anchor: None,
            anchor_label: None,
            attachments: Vec::new(),
            uploaded_image_labels: Vec::new(),
            dropped_images: Vec::new(),
        };
        cx.update(|cx| {
            let edit_gen = drafts::save_draft(
                &profile_id,
                &draft_key,
                Some(DraftData::Discussion {
                    text: "Arrived before crash".into(),
                    revision_id: None,
                    revision_label: None,
                    recipient: None,
                    dropped_images: Vec::new(),
                    place: None,
                }),
                cx,
            );
            drafts::keep_waiting(
                &profile_id,
                &draft_key,
                edit_gen,
                true,
                Outgoing {
                    request_id: req_id.clone(),
                    origin: origin.clone(),
                    was_uncertain: false,
                    replay_conflicted: false,
                    refused_reason: Some(drafts::WAITING_NOT_SENT_REASON.into()),
                    payload: payload.clone(),
                },
                cx,
            )
            .expect("keep_waiting");
        });
        drafts::promote_waiting(
            &profile_id,
            &draft_key,
            &req_id,
            Outgoing {
                request_id: req_id.clone(),
                origin,
                was_uncertain: false,
                replay_conflicted: false,
                refused_reason: None,
                payload,
            },
        )
        .expect("promote_waiting");
        drafts::reload_profile_for_test(&profile_id);

        let (win, mut vis) = open_doc_conv(&core, DOC_ID, None, cx);
        win.update(&mut vis, |c, _, _| c.open = true).unwrap();
        draw_window(&mut vis);
        assert!(
            core.requests()
                .iter()
                .all(|r| !(r.method == "POST" && r.path == msg_path)),
            "reopened unconfirmed message must not auto-post"
        );
        win.read_with(&vis, |c, _| {
            assert_eq!(c.messages.len(), 1);
            assert_eq!(c.messages[0].request_id, req_id);
            assert!(
                matches!(
                    &c.messages[0].delivery,
                    Delivery::Unconfirmed(note) if note.contains("May have been sent")
                ),
                "expected Unconfirmed May have been sent, got {:?}",
                c.messages[0].delivery
            );
        })
        .unwrap();

        // Retry posts once under the same request ID; the local row disappears and
        // the thread keeps entry 501 once.
        win.update(&mut vis, |c, _, cx| c.retry(0, cx)).unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |c, _| {
            c.messages[0].delivery == Delivery::Stored
        });
        draw_window(&mut vis);

        win.read_with(&vis, |c, _| {
            assert_eq!(c.messages[0].delivery, Delivery::Stored);
            assert!(
                c.thread
                    .rows
                    .iter()
                    .all(|row| !matches!(row.key, thread::Key::Local(_))),
                "local unconfirmed row must disappear after Retry"
            );
            assert_eq!(
                c.thread
                    .rows
                    .iter()
                    .filter(|row| matches!(row.key, thread::Key::Stored(501, _)))
                    .count(),
                1,
                "stored entry 501 must appear once in the thread"
            );
            let stored_entries = &c
                .stored
                .as_ref()
                .expect("stored")
                .page
                .as_ref()
                .expect("page")
                .entries;
            assert_eq!(
                stored_entries.iter().filter(|e| e.id == 501).count(),
                1,
                "stored page must contain entry 501 once"
            );
        })
        .unwrap();
        let posts: Vec<(Option<String>, Value)> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| {
                (
                    r.header("x-agent-interface-request-id").map(str::to_owned),
                    r.json(),
                )
            })
            .collect();
        close_doc_conv(win, &mut vis);
        assert!(drafts::get(&profile_id, &draft_key).is_none_or(|r| r.outgoing.is_none()));
        assert!(drafts::unowned_waiting(&profile_id, &draft_key).is_empty());
        drop(core);

        assert_eq!(posts.len(), 1, "retry must post once: {posts:?}");
        assert_eq!(posts[0].0.as_deref(), Some(req_id.as_str()));
        assert_eq!(posts[0].1["text"], json!("Arrived before crash"));
    }

    #[gpui::test]
    fn same_text_sent_then_entered_again_survives_reload(cx: &mut gpui::TestAppContext) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-waiting-same-text-twice");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(511, true, "Repeat me", Some("delivered"))
            })),
        );

        let (win, mut vis) = open_record_doc_conv(&core, doc_report_item(42, DOC_ID), false, cx);
        win.update(&mut vis, |c, _, cx| {
            c.active = true;
            c.open = true;
            c.stored.as_mut().expect("stored").reading = true;
            c.set_draft_for_test("Repeat me", cx);
        })
        .unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Repeat me"
                )
            })
        });

        // Send "Repeat me" while waiting, immediately type "Repeat me" again, then let
        // the first send complete and reload from disk.
        win.update(&mut vis, |c, _, cx| {
            c.send(cx);
        })
        .unwrap();
        win.update(&mut vis, |c, _, cx| {
            c.set_draft_for_test("Repeat me", cx);
        })
        .unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Repeat me"
                )
            })
        });
        win.update(&mut vis, |c, _, cx| {
            c.stored.as_mut().expect("stored").reading = false;
            c.refresh(cx);
        })
        .unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |c, _| {
            c.messages[0].delivery == Delivery::Stored
        });
        vis.run_until_parked();

        let posts: Vec<Value> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| r.json())
            .collect();
        close_doc_conv(win, &mut vis);
        drafts::reload_profile_for_test(&profile_id);
        let reloaded = drafts::get(&profile_id, &draft_key);
        let waiting = drafts::unowned_waiting(&profile_id, &draft_key);
        drop(core);

        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["text"], json!("Repeat me"));
        assert!(waiting.is_empty());
        assert!(reloaded.is_some_and(|r| {
            r.outgoing.is_none()
                && matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Repeat me"
                )
        }));
    }

    #[gpui::test]
    fn restored_waiting_row_belongs_to_one_pane_and_stays_hidden_while_retry_runs(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-waiting-single-owner-retry");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        let identity = core.connection().identity().clone();
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(521, true, "Owned by one pane", Some("delivered"))
            })),
        );

        // Seed one persisted waiting entry on disk with no living pane.
        let req_id = uuid::Uuid::now_v7().simple().to_string();
        let origin = Origin::from_identity(&identity);
        cx.update(|cx| {
            let edit_gen = drafts::save_draft(
                &profile_id,
                &draft_key,
                Some(DraftData::Discussion {
                    text: "Owned by one pane".into(),
                    revision_id: Some("42".into()),
                    revision_label: Some("rev #42".into()),
                    recipient: None,
                    dropped_images: Vec::new(),
                    place: None,
                }),
                cx,
            );
            drafts::keep_waiting(
                &profile_id,
                &draft_key,
                edit_gen,
                true,
                Outgoing {
                    request_id: req_id.clone(),
                    origin,
                    was_uncertain: false,
                    replay_conflicted: false,
                    refused_reason: Some(drafts::WAITING_NOT_SENT_REASON.into()),
                    payload: OutgoingPayload::StoredConversation {
                        artifact_kind: Kind::Document,
                        artifact_id: DOC_ID.into(),
                        text: "Owned by one pane".into(),
                        recipient: None,
                        anchor: None,
                        anchor_label: Some("rev #42".into()),
                        attachments: Vec::new(),
                        uploaded_image_labels: Vec::new(),
                        dropped_images: Vec::new(),
                    },
                },
                cx,
            )
            .expect("keep_waiting");
        });
        drafts::flush_all().expect("flush waiting entry");
        drafts::reload_profile_for_test(&profile_id);
        assert_eq!(drafts::unowned_waiting(&profile_id, &draft_key).len(), 1);

        // Open B and C: B claims the restored waiting row; C does not show it.
        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let (win_c, mut vis_c) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        win_c.update(&mut vis_c, |c, _, _| c.open = true).unwrap();
        draw_window(&mut vis_c);

        win_b
            .read_with(&vis_b, |c, _| {
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].request_id, req_id);
                assert_eq!(c.messages[0].text, "Owned by one pane");
                assert!(c.messages[0].waiting_entry);
                assert_eq!(
                    c.messages[0].delivery,
                    Delivery::NotSent(drafts::WAITING_NOT_SENT_REASON.into())
                );
            })
            .unwrap();
        win_c
            .read_with(&vis_c, |c, cx| {
                assert!(
                    c.messages.is_empty(),
                    "pane C must not show a waiting row already owned by pane B"
                );
                assert!(c.draft(cx).is_empty());
            })
            .unwrap();
        assert!(drafts::unowned_waiting(&profile_id, &draft_key).is_empty());

        // Retry in B and close B's window in the same turn before the worker runs:
        // ownership stays with the active worker so C still shows nothing.
        let weak_b = win_b
            .update(&mut vis_b, |c, window, cx| {
                c.retry(0, cx);
                assert_eq!(c.messages.len(), 1);
                assert!(c.messages[0].waiting_worker_active());
                window.remove_window();
                cx.entity().downgrade()
            })
            .unwrap();
        drop(vis_b);
        assert!(
            weak_b.upgrade().is_none(),
            "pane B must be released before the worker runs"
        );
        assert!(
            core.requests()
                .iter()
                .all(|r| !(r.method == "POST" && r.path == msg_path)),
            "worker must not have posted before being driven"
        );
        cx.update(drafts::notify_changed);
        win_c
            .read_with(&vis_c, |c, cx| {
                assert!(
                    c.messages.is_empty(),
                    "pane C must show nothing while B's retry worker holds the waiting entry"
                );
                assert!(c.draft(cx).is_empty());
            })
            .unwrap();

        // Let the worker run and accept the POST: exactly one POST, C still has no row
        // and an empty field, pressing Send in C posts nothing, and no entry remains.
        let post = drive_until_request(&core, &mut vis_c, 0, "POST", &msg_path, TEST_TIMEOUT);
        wait_until(&mut vis_c, win_c, TEST_TIMEOUT, |_, _| {
            drafts::unsent_count(&profile_id) == Some(0)
        });
        vis_c.run_until_parked();
        draw_window(&mut vis_c);

        win_c
            .update(&mut vis_c, |c, _, cx| {
                assert!(
                    c.messages.is_empty(),
                    "pane C must still have no row after B's retry POST succeeds"
                );
                assert!(c.draft(cx).is_empty());
                c.send(cx);
                assert!(c.messages.is_empty());
            })
            .unwrap();
        vis_c.run_until_parked();
        let posts: Vec<(Option<String>, Value)> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| {
                (
                    r.header("x-agent-interface-request-id").map(str::to_owned),
                    r.json(),
                )
            })
            .collect();
        close_doc_conv(win_c, &mut vis_c);
        drafts::flush_all().expect("flush settled store");
        drafts::reload_profile_for_test(&profile_id);
        let remaining_record = drafts::get(&profile_id, &draft_key);
        let remaining_waiting = drafts::unowned_waiting(&profile_id, &draft_key);
        let remaining_unsent = drafts::unsent_count(&profile_id);
        drop(core);

        assert_eq!(posts.len(), 1, "expected exactly one POST: {posts:?}");
        assert_eq!(
            post.header("x-agent-interface-request-id"),
            Some(req_id.as_str())
        );
        assert_eq!(posts[0].0.as_deref(), Some(req_id.as_str()));
        assert_eq!(posts[0].1["text"], json!("Owned by one pane"));
        assert!(
            remaining_record.is_none(),
            "expected no record left in store, got {remaining_record:?}"
        );
        assert!(remaining_waiting.is_empty());
        assert_eq!(remaining_unsent, Some(0));
    }

    #[gpui::test]
    fn reopened_two_panes_retry_in_first_leaves_second_empty_with_one_post(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-waiting-two-panes-retry-stays-open");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        let identity = core.connection().identity().clone();
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(522, true, "Retry once across panes", Some("delivered"))
            })),
        );

        let req_id = uuid::Uuid::now_v7().simple().to_string();
        let origin = Origin::from_identity(&identity);
        cx.update(|cx| {
            let edit_gen = drafts::save_draft(
                &profile_id,
                &draft_key,
                Some(DraftData::Discussion {
                    text: "Retry once across panes".into(),
                    revision_id: Some("42".into()),
                    revision_label: Some("rev #42".into()),
                    recipient: None,
                    dropped_images: Vec::new(),
                    place: None,
                }),
                cx,
            );
            drafts::keep_waiting(
                &profile_id,
                &draft_key,
                edit_gen,
                true,
                Outgoing {
                    request_id: req_id.clone(),
                    origin,
                    was_uncertain: false,
                    replay_conflicted: false,
                    refused_reason: Some(drafts::WAITING_NOT_SENT_REASON.into()),
                    payload: OutgoingPayload::StoredConversation {
                        artifact_kind: Kind::Document,
                        artifact_id: DOC_ID.into(),
                        text: "Retry once across panes".into(),
                        recipient: None,
                        anchor: None,
                        anchor_label: Some("rev #42".into()),
                        attachments: Vec::new(),
                        uploaded_image_labels: Vec::new(),
                        dropped_images: Vec::new(),
                    },
                },
                cx,
            )
            .expect("keep_waiting");
        });
        drafts::flush_all().expect("flush waiting entry");
        drafts::reload_profile_for_test(&profile_id);

        // Open B and C after restart: B has the waiting row; C has no row and an empty field.
        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let (win_c, mut vis_c) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        win_c.update(&mut vis_c, |c, _, _| c.open = true).unwrap();
        draw_window(&mut vis_c);

        win_b
            .read_with(&vis_b, |c, _| {
                assert_eq!(c.messages.len(), 1);
                assert_eq!(c.messages[0].request_id, req_id);
                assert!(c.messages[0].waiting_entry);
            })
            .unwrap();
        win_c
            .read_with(&vis_c, |c, cx| {
                assert!(
                    c.messages.is_empty(),
                    "pane C must have no row before Retry in B"
                );
                assert!(c.draft(cx).is_empty());
            })
            .unwrap();

        // Retry in B while B stays open until stored: C still has nothing to Edit and Send posts nothing.
        win_b.update(&mut vis_b, |c, _, cx| c.retry(0, cx)).unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.messages[0].delivery == Delivery::Stored
        });
        vis_c.run_until_parked();
        draw_window(&mut vis_c);

        win_c
            .update(&mut vis_c, |c, _, cx| {
                assert!(
                    c.messages.is_empty(),
                    "pane C must have no row after B's Retry is stored"
                );
                assert!(c.draft(cx).is_empty());
                c.send(cx);
                assert!(c.messages.is_empty());
            })
            .unwrap();
        vis_c.run_until_parked();

        // Close B: C still has no row and an empty field, and pressing Send in C posts nothing.
        close_doc_conv(win_b, &mut vis_b);
        drop(vis_b);
        vis_c.run_until_parked();
        draw_window(&mut vis_c);

        win_c
            .update(&mut vis_c, |c, _, cx| {
                assert!(
                    c.messages.is_empty(),
                    "pane C must have no row after B closes"
                );
                assert!(c.draft(cx).is_empty());
                c.send(cx);
                assert!(c.messages.is_empty());
            })
            .unwrap();
        vis_c.run_until_parked();

        let posts: Vec<(Option<String>, Value)> = core
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == msg_path)
            .map(|r| {
                (
                    r.header("x-agent-interface-request-id").map(str::to_owned),
                    r.json(),
                )
            })
            .collect();
        close_doc_conv(win_c, &mut vis_c);
        drafts::flush_all().expect("flush settled store");
        drafts::reload_profile_for_test(&profile_id);
        let remaining_record = drafts::get(&profile_id, &draft_key);
        let remaining_waiting = drafts::unowned_waiting(&profile_id, &draft_key);
        drop(core);

        assert_eq!(posts.len(), 1, "expected exactly one POST: {posts:?}");
        assert_eq!(posts[0].0.as_deref(), Some(req_id.as_str()));
        assert_eq!(posts[0].1["text"], json!("Retry once across panes"));
        assert!(remaining_record.is_none());
        assert!(remaining_waiting.is_empty());
    }

    /// The pane that sent it is gone, so another one on the same discussion has
    /// to say that it was not sent: it holds back the next message.
    #[gpui::test]
    fn a_message_refused_after_its_pane_closed_shows_in_the_other_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let core = FakeCore::start("conv-refused-other-pane");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &format!("{conv_base}?limit=50"),
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue(
            "POST",
            &format!("{conv_base}/messages"),
            FakeReply::json(
                422,
                json!({"result": "refused", "error": "too_long", "message": "Too long."}),
            ),
        );
        let (win_a, mut vis_a) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        win_b.update(&mut vis_b, |c, _, _| c.open = true).unwrap();
        draw_window(&mut vis_b);

        // One of its own that waits for its turn must not hide it.
        let waits = || {
            let text = "Message C".into();
            Message::local("waits".into(), None, text, None, 1.0, Delivery::Sending)
        };
        win_b
            .update(&mut vis_b, |c, _, _| c.messages.push(waits()))
            .unwrap();
        win_a
            .update(&mut vis_a, |c, _, cx| c.set_draft_for_test("Message A", cx))
            .unwrap();
        win_a.update(&mut vis_a, |c, _, cx| c.send(cx)).unwrap();
        close_doc_conv(win_a, &mut vis_a);
        drop(vis_a);
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key)
                .and_then(|record| record.outgoing)
                .is_some_and(|outgoing| outgoing.refused_reason.is_some())
        });
        vis_b.run_until_parked();
        draw_window(&mut vis_b);

        win_b
            .update(&mut vis_b, |c, _, cx| {
                let rows: Vec<_> = c.messages.iter().map(|m| (&*m.text, &m.delivery)).collect();
                let refused = Delivery::NotSent("Too long.".into());
                assert_eq!(rows[1..], [("Message A", &refused)]);
                c.set_draft_for_test("Message B", cx);
                assert!(!c.can_send(cx));
                c.discard_not_sent(1, cx);
                assert!(c.can_send(cx), "Discard lets the next one go");
                c.messages[0].delivery = Delivery::Moved;
            })
            .unwrap();
        close_doc_conv(win_b, &mut vis_b);
        drop(core);
    }

    /// The pane that sent a message whose arrival nobody confirmed follows what
    /// becomes of it in another one.
    #[gpui::test]
    fn an_unconfirmed_message_confirmed_from_another_pane_leaves_its_own(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let msg_path = format!("{conv_base}/messages");
        let core = FakeCore::start("conv-confirmed-elsewhere");
        core.route(
            "GET",
            &format!("{conv_base}?limit=50"),
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        core.enqueue("POST", &msg_path, FakeReply::raw(504, "{}"));
        core.enqueue(
            "POST",
            &msg_path,
            FakeReply::ok(json!({
                "result": "accepted",
                "entry": entry_json(531, true, "Message A", Some("delivered"))
            })),
        );
        let (win_a, mut vis_a) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        for (win, vis) in [(win_a, &mut vis_a), (win_b, &mut vis_b)] {
            win.update(vis, |c, _, _| c.open = true).unwrap();
            draw_window(vis);
        }
        win_a
            .update(&mut vis_a, |c, _, cx| c.set_draft_for_test("Message A", cx))
            .unwrap();
        win_a.update(&mut vis_a, |c, _, cx| c.send(cx)).unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |c, _| {
            matches!(c.messages[0].delivery, Delivery::Unconfirmed(_))
        });
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.messages.len() == 1
        });
        win_b.update(&mut vis_b, |c, _, cx| c.retry(0, cx)).unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.messages[0].delivery == Delivery::Stored
        });
        vis_a.run_until_parked();
        let shown = win_a.read_with(&vis_a, |c, _| c.messages[0].is_shown());
        close_doc_conv(win_b, &mut vis_b);
        close_doc_conv(win_a, &mut vis_a);
        drop(core);
        assert!(!shown.unwrap(), "still said to be unconfirmed");
    }

    /// Leave a message about the document refused, as a pane that closed does.
    fn leave_refused(core: &FakeCore) -> (String, DraftKey, Outgoing) {
        core.route(
            "GET",
            &format!("/api/conversations/document/{DOC_ID}?limit=50"),
            FakeReply::ok(conversation_page(vec![], None, None)),
        );
        let profile_id = core.profile_id().to_owned();
        let key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        let outgoing = Outgoing {
            request_id: uuid::Uuid::now_v7().simple().to_string(),
            origin: Origin::from_identity(core.connection().identity()),
            was_uncertain: false,
            replay_conflicted: false,
            refused_reason: None,
            payload: OutgoingPayload::StoredConversation {
                artifact_kind: Kind::Document,
                artifact_id: DOC_ID.into(),
                text: "Message A".into(),
                recipient: None,
                anchor: None,
                anchor_label: Some("rev #42".into()),
                attachments: Vec::new(),
                uploaded_image_labels: Vec::new(),
                dropped_images: Vec::new(),
            },
        };
        drafts::mark_outgoing(&profile_id, &key, outgoing.clone()).unwrap();
        let (id, why) = (&outgoing.request_id, Some("Too long."));
        let _ = drafts::settle_refused_on_worker(&profile_id, &key, id, None, why);
        (profile_id, key, outgoing)
    }

    /// Both copies would send it, or a draft begun in the other one be lost.
    #[gpui::test]
    fn edit_looks_first_at_what_another_copy_of_the_app_wrote(cx: &mut gpui::TestAppContext) {
        let core = FakeCore::start("conv-edit-other-copy");
        let (profile_id, key, _) = leave_refused(&core);
        let path = drafts::profile_file_path_for_test(&profile_id).expect("drafts file");
        let kept = std::fs::read_to_string(&path).expect("kept refusal");
        let (win, mut vis) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let mut edit = |written: &str| {
            std::fs::write(&path, written).unwrap();
            win.update(&mut vis, |c, window, cx| {
                c.set_draft_for_test("", cx);
                c.edit(0, window, cx);
            })
            .unwrap();
            vis.run_until_parked();
            win.read_with(&vis, |c, cx| {
                (c.messages[0].is_shown(), c.draft(cx).to_owned())
            })
            .unwrap()
        };
        assert_eq!(edit("{"), (true, String::new()), "nobody knows if it went");
        let mut file: serde_json::Value = serde_json::from_str(&kept).unwrap();
        file["entries"][key.storage_key()]["draft"] =
            json!({"kind": "discussion", "text": "Newer"});
        assert_eq!(edit(&file.to_string()), (true, "Newer".to_owned()));
        file["entries"] = json!({});
        assert_eq!(edit(&file.to_string()), (false, String::new()), "it went");
        close_doc_conv(win, &mut vis);
        drop(core);
    }

    /// The file may be read late, when the person types elsewhere already.
    #[gpui::test]
    fn edit_takes_the_keys_only_if_the_person_stayed(cx: &mut gpui::TestAppContext) {
        for left in [false, true] {
            let core = FakeCore::start(&format!("conv-edit-keys-{left}"));
            let _ = leave_refused(&core);
            let (win, mut vis) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
            win.update(&mut vis, |c, _, _| c.open = true).unwrap();
            draw_window(&mut vis);
            let elsewhere = win.update(&mut vis, |c, window, cx| {
                let elsewhere = cx.focus_handle();
                c.edit(0, window, cx);
                if left {
                    window.focus(&elsewhere, cx);
                }
                elsewhere
            });
            vis.run_until_parked();
            let (typed_here, text) = win
                .update(&mut vis, |c, window, cx| {
                    let field = c.field.read(cx).focus.clone();
                    (field.is_focused(window), c.draft(cx).to_owned())
                })
                .unwrap();
            drop(elsewhere);
            close_doc_conv(win, &mut vis);
            drop(core);
            assert_eq!(text, "Message A");
            assert_eq!(typed_here, !left);
        }
    }

    /// Other windows show the drafts that were taken over, too.
    #[gpui::test]
    fn drafts_taken_over_for_edit_are_announced_though_its_window_closed(
        cx: &mut gpui::TestAppContext,
    ) {
        let core = FakeCore::start("conv-edit-closed");
        let _ = leave_refused(&core);
        let (win, mut vis) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let told = Rc::new(Cell::new(false));
        let listener = told.clone();
        let _listening =
            cx.update(|cx| cx.observe_global::<drafts::Changed>(move |_| listener.set(true)));
        win.update(&mut vis, |c, window, cx| {
            c.edit(0, window, cx);
            window.remove_window();
        })
        .unwrap();
        told.set(false);
        cx.run_until_parked();
        drop(core);
        assert!(told.get());
    }

    /// Edited as a refused one, it would be sent twice without a warning.
    #[gpui::test]
    fn a_refused_message_sent_again_under_its_id_is_shown_as_unconfirmed(
        cx: &mut gpui::TestAppContext,
    ) {
        let core = FakeCore::start("conv-refused-then-unconfirmed");
        let (profile_id, key, outgoing) = leave_refused(&core);
        let (win, mut vis) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        win.update(&mut vis, |c, _, _| c.open = true).unwrap();
        draw_window(&mut vis);
        let id = outgoing.request_id.clone();
        drafts::mark_outgoing_replacing_refused(&profile_id, &key, outgoing, Some(&id)).unwrap();
        drafts::settle_uncertain_on_worker(&profile_id, &key, &id);
        vis.update(|_, cx| drafts::notify_changed(cx));
        vis.run_until_parked();
        let unconfirmed = win.read_with(&vis, |c, _| {
            let shown = c.messages.iter().filter(|m| m.is_shown());
            shown
                .map(|m| matches!(m.delivery, Delivery::Unconfirmed(_)))
                .collect::<Vec<_>>()
        });
        close_doc_conv(win, &mut vis);
        drop(core);
        assert_eq!(unconfirmed.unwrap(), [true]);
    }

    /// A row two panes restored from one record goes from the second once the
    /// first has sent the message: editing it there would send it twice.
    #[gpui::test]
    fn a_restored_message_sent_from_one_pane_leaves_the_other(cx: &mut gpui::TestAppContext) {
        for uncertain in [false, true] {
            let conv_base = format!("/api/conversations/document/{DOC_ID}");
            let msg_path = format!("{conv_base}/messages");
            let core = FakeCore::start(&format!("conv-settled-elsewhere-{uncertain}"));
            let profile_id = core.profile_id().to_owned();
            let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
                kind: Kind::Document,
                id: DOC_ID.into(),
            });
            core.route(
                "GET",
                &format!("{conv_base}?limit=50"),
                FakeReply::ok(conversation_page(vec![], None, None)),
            );
            core.enqueue(
                "POST",
                &msg_path,
                FakeReply::ok(json!({
                    "result": "accepted",
                    "entry": entry_json(530, true, "Message A", Some("delivered"))
                })),
            );
            let req_id = uuid::Uuid::now_v7().simple().to_string();
            drafts::mark_outgoing(
                &profile_id,
                &draft_key,
                Outgoing {
                    request_id: req_id.clone(),
                    origin: Origin::from_identity(core.connection().identity()),
                    was_uncertain: false,
                    replay_conflicted: false,
                    refused_reason: None,
                    payload: OutgoingPayload::StoredConversation {
                        artifact_kind: Kind::Document,
                        artifact_id: DOC_ID.into(),
                        text: "Message A".into(),
                        recipient: None,
                        anchor: None,
                        anchor_label: Some("rev #42".into()),
                        attachments: Vec::new(),
                        uploaded_image_labels: Vec::new(),
                        dropped_images: Vec::new(),
                    },
                },
            )
            .unwrap();
            if uncertain {
                drafts::settle_uncertain_on_worker(&profile_id, &draft_key, &req_id);
            } else {
                let why = Some("Too long.");
                let _ =
                    drafts::settle_refused_on_worker(&profile_id, &draft_key, &req_id, None, why);
            }

            let (win_a, mut vis_a) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
            let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
            win_b.update(&mut vis_b, |c, _, _| c.open = true).unwrap();
            draw_window(&mut vis_b);
            let shown = win_b.read_with(&vis_b, |c, _| c.messages.len()).unwrap();
            assert_eq!(shown, 1, "both restored it");
            win_a.update(&mut vis_a, |c, _, cx| c.retry(0, cx)).unwrap();
            wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |c, _| {
                c.messages[0].delivery == Delivery::Stored
            });
            vis_b.run_until_parked();
            draw_window(&mut vis_b);

            let (row, text) = win_b
                .update(&mut vis_b, |c, window, cx| {
                    if uncertain {
                        c.edit_uncertain(0, window, cx);
                    } else {
                        c.edit(0, window, cx);
                    }
                    (c.messages[0].is_shown(), c.draft(cx).to_owned())
                })
                .unwrap();
            let kept = drafts::get(&profile_id, &draft_key);
            close_doc_conv(win_b, &mut vis_b);
            close_doc_conv(win_a, &mut vis_a);
            drop(core);
            assert_eq!(text, "", "what was sent is back in the message box");
            assert!(kept.is_none(), "it would be sent once more: {kept:?}");
            assert!(!row, "the row of what was sent stays");
        }
    }

    #[gpui::test]
    fn waking_hidden_pane_when_follow_panel_opens_chat_clears_sent_draft(
        cx: &mut gpui::TestAppContext,
    ) {
        let (mut harness, _meta42, profile_id, draft_key, _msg_path) = open_two_revision_document(
            "doc-wake-follow-panel-sync",
            |core, conv_base| {
                let msg_path = format!("{conv_base}/messages");
                let read_path = format!("{conv_base}/read");
                core.route(
                    "POST",
                    &read_path,
                    FakeReply::ok(json!({ "read_through": 341, "unread": 0, "total": 1 })),
                );
                core.enqueue(
                    "POST",
                    &msg_path,
                    FakeReply::ok(json!({
                        "result": "accepted",
                        "entry": entry_json(
                            341,
                            true,
                            "Sent while hidden",
                            Some("delivered")
                        )
                    })),
                );
            },
            cx,
        );

        // Type draft in pane A, close its chat panel, then hide pane A.
        harness.update(|pane, _, cx| {
            let conv = pane.conversation.clone().expect("pane A conversation");
            conv.update(cx, |c, cx| c.set_draft_for_test("Sent while hidden", cx));
        });
        harness.wait_until(|_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(
                    r.draft,
                    Some(DraftData::Discussion { ref text, .. }) if text == "Sent while hidden"
                )
            })
        });
        let item = harness.read(|pane, _| pane.reports.open.clone().expect("open document"));
        harness.update(|pane, window, cx| {
            let conv = pane.conversation.clone().expect("pane A conversation");
            conv.update(cx, |c, cx| c.close(window, cx));
            let _ = pane.set_visible(false, false, cx);
        });

        // Pane B opens Chat for the same document (recording PANELS open) and sends the draft.
        let (win_b, mut vis_b) = open_record_doc_conv(&harness.core, item, true, cx);
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            c.stored.as_ref().is_some_and(Stored::live)
        });
        win_b
            .update(&mut vis_b, |c, window, cx| {
                c.open_panel(window, cx);
                c.send(cx);
            })
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |c, _| {
            let settled = c
                .messages
                .last()
                .is_some_and(|m| m.delivery == Delivery::Stored);
            let cleared = drafts::get(&profile_id, &draft_key)
                .is_none_or(|r| r.draft.is_none() && r.outgoing.is_none());
            settled && cleared
        });
        close_doc_conv(win_b, &mut vis_b);

        // Show pane A again: wake() calls follow_panel() which opens Chat and returns true,
        // skipping read_now(); follow_panel() must still sync and clear the sent draft.
        harness.update(|pane, _, cx| {
            let _ = pane.set_visible(true, false, cx);
            pane.wake(cx);
        });
        harness.visual.run_until_parked();

        let (panel_open, draft_after, can_send_after) = harness.read(|pane, cx| {
            let conv = pane.conversation.as_ref().expect("pane A conversation");
            let c = conv.read(cx);
            (c.panel_is_open(), c.draft(cx).to_owned(), c.can_send(cx))
        });
        harness.finish();

        assert!(panel_open, "follow_panel should reopen chat on wake");
        assert!(
            draft_after.is_empty(),
            "waking pane kept sent draft {draft_after:?}"
        );
        assert!(!can_send_after);
    }

    #[gpui::test]
    fn syncing_other_panes_edit_does_not_mark_live_local_images_dropped_or_double_labels(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::io::Write;
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let core = FakeCore::start("conv-live-image-label-sync");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );

        let (win_a, mut vis_a) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);
        let (win_b, mut vis_b) = open_doc_conv(&core, DOC_ID, Some(("41", "rev #41")), cx);

        let mut file = tempfile::Builder::new()
            .suffix(".png")
            .tempfile()
            .expect("temp png");
        file.write_all(&tiny_png_bytes()).unwrap();
        file.flush().unwrap();

        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.attach(vec![images::Source::File(file.path().to_path_buf())], cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |c, _| {
            c.loading_images == 0 && c.draft_images.len() == 1
        });
        let label = win_a
            .read_with(&vis_a, |c, _| c.draft_images[0].label.clone())
            .unwrap();

        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("First", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "First")
            })
        });
        vis_b.run_until_parked();

        // B edits the draft; A syncs B's text while keeping its live local picture.
        win_b
            .update(&mut vis_b, |c, _, cx| {
                c.set_draft_for_test("Second", cx);
            })
            .unwrap();
        wait_until(&mut vis_b, win_b, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "Second")
            })
        });
        vis_a.run_until_parked();

        let (a_text, a_live_imgs, a_restored_dropped, a_notice) = win_a
            .read_with(&vis_a, |c, cx| {
                (
                    c.draft(cx).to_owned(),
                    c.draft_images.len(),
                    c.restored_dropped_images.clone(),
                    c.dropped_images_notice.clone(),
                )
            })
            .unwrap();

        // A edits again: the picture label must be stored once, not doubled.
        win_a
            .update(&mut vis_a, |c, _, cx| {
                c.set_draft_for_test("Third", cx);
            })
            .unwrap();
        wait_until(&mut vis_a, win_a, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| {
                matches!(r.draft, Some(DraftData::Discussion { ref text, .. }) if text == "Third")
            })
        });
        let stored_labels = match drafts::get(&profile_id, &draft_key).and_then(|r| r.draft) {
            Some(DraftData::Discussion { dropped_images, .. }) => dropped_images,
            _ => Vec::new(),
        };
        close_doc_conv(win_b, &mut vis_b);
        close_doc_conv(win_a, &mut vis_a);
        drop(core);

        assert_eq!(a_text, "Second");
        assert_eq!(a_live_imgs, 1);
        assert!(
            a_restored_dropped.is_empty(),
            "live local picture marked dropped: {a_restored_dropped:?}"
        );
        assert!(
            a_notice.is_none(),
            "unexpected not-recovered notice for live local picture: {a_notice:?}"
        );
        assert_eq!(
            stored_labels,
            vec![label],
            "picture label was doubled in store"
        );
    }

    #[gpui::test]
    fn replacing_draft_with_spaces_keeps_spaces_without_sync_clearing(
        cx: &mut gpui::TestAppContext,
    ) {
        let conv_base = format!("/api/conversations/document/{DOC_ID}");
        let conv_path = format!("{conv_base}?limit=50");
        let core = FakeCore::start("conv-spaces-draft");
        let profile_id = core.profile_id().to_owned();
        let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
            kind: Kind::Document,
            id: DOC_ID.into(),
        });
        core.route(
            "GET",
            &conv_path,
            FakeReply::ok(conversation_page(vec![], None, None)),
        );

        let (win, mut vis) = open_doc_conv(&core, DOC_ID, Some(("42", "rev #42")), cx);

        // Replacing text with only spaces drops the record from the store to (0, false)
        // while the composer holds (gen, false); sync_draft must not wipe the spaces.
        win.update(&mut vis, |c, _, cx| {
            c.set_draft_for_test("hello", cx);
        })
        .unwrap();
        wait_until(&mut vis, win, TEST_TIMEOUT, |_, _| {
            drafts::get(&profile_id, &draft_key).is_some_and(|r| r.draft.is_some())
        });
        win.update(&mut vis, |c, _, cx| {
            c.set_draft_for_test("   ", cx);
        })
        .unwrap();
        vis.run_until_parked();
        let spaces_after_replace = win.read_with(&vis, |c, cx| c.draft(cx).to_owned()).unwrap();
        let store_empty_after_replace =
            drafts::get(&profile_id, &draft_key).is_none_or(|r| r.draft.is_none());
        close_doc_conv(win, &mut vis);
        drop(core);

        assert!(store_empty_after_replace);
        assert_eq!(spaces_after_replace, "   ");
    }

    // `debug_bounds` is recorded only with debug assertions.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_long_draft_in_a_short_pane_keeps_header_thread_and_composer_in_the_card(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::io::Write;

        struct ShortPane {
            height: gpui::Pixels,
            conversation: Entity<Conversation>,
        }

        impl gpui::Render for ShortPane {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui::div()
                    .w(px(400.))
                    .h(self.height)
                    .flex()
                    .flex_col()
                    .child(self.conversation.clone())
            }
        }

        let t = crate::desktop::design::tokens();
        let base = format!("/api/conversations/document/{DOC_ID}");
        let path = format!("{base}?limit=50");
        let read_path = format!("{base}/read");
        let entries: Vec<Value> = (1..=40)
            .map(|id| {
                entry_json(
                    id,
                    id % 2 == 1,
                    &format!("Message {id} in a thread that must stay visible"),
                    Some("delivered"),
                )
            })
            .collect();
        let initial = conversation_page(entries, Some(40), None);
        let core = FakeCore::start("conv-short-pane-draft");
        core.route("GET", &path, FakeReply::ok(initial));
        core.route(
            "POST",
            &read_path,
            FakeReply::ok(json!({ "read_through": 40, "unread": 0, "total": 40 })),
        );

        let connection = core.connection();
        let visible = Rc::new(Cell::new(true));
        let (window, mut visual) = open_window(cx, move |window, cx| {
            let conversation = cx.new(|cx| {
                let mut conv = Conversation::about_reference(
                    ReferenceTarget {
                        connection,
                        kind: Kind::Document,
                        id: DOC_ID.into(),
                    },
                    visible,
                    window,
                    cx,
                );
                conv.set_active(true, cx);
                conv
            });
            ShortPane {
                height: px(280.),
                conversation,
            }
        });
        let conv = window
            .read_with(&visual, |pane, _| pane.conversation.clone())
            .unwrap();
        wait_until(&mut visual, window, TEST_TIMEOUT, |pane, cx| {
            pane.conversation
                .read(cx)
                .stored
                .as_ref()
                .is_some_and(|s| s.page.is_some())
        });

        let settle = |visual: &mut VisualTestContext| {
            for _ in 0..4 {
                draw_window(visual);
            }
        };
        let read_bounds = |visual: &mut VisualTestContext| {
            let mut get = |name: &'static str| {
                visual
                    .debug_bounds(name)
                    .unwrap_or_else(|| panic!("missing debug bounds for {name}"))
            };
            (
                get("conversation-card"),
                get("conversation-header"),
                get("conversation-close"),
                get("conversation-thread"),
                get("conversation-composer"),
                get("conversation-send"),
            )
        };

        // Long draft in a short pane (280 px inside a taller viewport):
        // header + close stay whole, thread keeps at least `thread_least`,
        // composer + send stay inside the card, and the field shrinks below
        // its wrapped text while keeping at least one line.
        let long_draft = "Long draft line that wraps and grows past the pane height.\n".repeat(40);
        visual.update(|_, cx| {
            conv.update(cx, |c, cx| c.set_draft_for_test(&long_draft, cx));
        });
        settle(&mut visual);

        let (card, header, close, thread, composer, send) = read_bounds(&mut visual);
        let tol = px(1.0);
        assert!(
            header.top() >= card.top() - tol && header.bottom() <= card.bottom() + tol,
            "header {header:?} escaped card {card:?}"
        );
        assert!(
            header.size.height >= px(t.size.conversation_header) - tol,
            "header shrunk below token height: {:?}",
            header.size.height
        );
        assert!(
            close.top() >= card.top() - tol && close.bottom() <= card.bottom() + tol,
            "close button {close:?} escaped card {card:?}"
        );
        assert!(
            thread.size.height >= px(t.size.thread_least) - tol,
            "thread shrunk below thread_least ({}): {:?}",
            t.size.thread_least,
            thread.size.height
        );
        assert!(
            thread.bottom() <= composer.top() + tol,
            "thread {thread:?} overlapped composer {composer:?}"
        );
        assert!(
            composer.bottom() <= card.bottom() + tol && send.bottom() <= card.bottom() + tol,
            "composer {composer:?} or send {send:?} clipped past card {card:?}"
        );
        let (field_shown, field_total, line) = conv.read_with(&visual, |c, cx| {
            let field = c.field.read(cx);
            let (_, shown, total) = field.scrolled().expect("field did not paint");
            (shown, total, f32::from(field.line_height()))
        });
        assert!(
            field_shown >= line - 1.0 && field_shown < field_total,
            "field height {field_shown} should stay between one line ({line}) and its text ({field_total})"
        );

        // Attach a picture on top of the answer quote (`anchor` is already set
        // by `about_reference`) and shrink the pane to 250 px, below
        // `header + thread_least + composer_min`: header first, then composer
        // (with quote + picture + one-line field + send), then messages.
        let mut file = tempfile::Builder::new().suffix(".png").tempfile().unwrap();
        file.write_all(&tiny_png_bytes()).unwrap();
        file.flush().unwrap();
        visual.update(|_, cx| {
            conv.update(cx, |c, cx| {
                c.attach(vec![images::Source::File(file.path().to_path_buf())], cx);
            });
        });
        wait_until(&mut visual, window, TEST_TIMEOUT, |pane, cx| {
            let c = pane.conversation.read(cx);
            c.loading_images == 0 && c.draft_images.len() == 1
        });
        window
            .update(&mut visual, |pane, _, cx| {
                pane.height = px(250.);
                cx.notify();
            })
            .unwrap();
        settle(&mut visual);

        let (card, header, close, thread, composer, send) = read_bounds(&mut visual);
        assert!(
            header.size.height >= px(t.size.conversation_header) - tol
                && close.bottom() <= card.bottom() + tol,
            "header {header:?} or close {close:?} did not stay whole in ultra-short card {card:?}"
        );
        assert!(
            composer.top() >= header.bottom() - tol
                && composer.bottom() <= card.bottom() + tol
                && send.bottom() <= card.bottom() + tol,
            "composer {composer:?} or send {send:?} escaped ultra-short card {card:?}"
        );
        assert!(
            thread.bottom() <= composer.top() + tol,
            "thread {thread:?} overlapped composer {composer:?} in ultra-short pane"
        );
        let (field_shown, line) = conv.read_with(&visual, |c, cx| {
            let field = c.field.read(cx);
            let (_, shown, _) = field.scrolled().expect("field did not paint");
            (shown, f32::from(field.line_height()))
        });
        assert!(
            field_shown >= line - 1.0,
            "field height {field_shown} shrunk below one line ({line}) in ultra-short pane"
        );

        // At 175 px (155 px card) with quote and attached picture,
        // `conversation-above` keeps at least `1 * icon_button` so attachments
        // stay reachable by scrolling while Send stays whole inside the card.
        window
            .update(&mut visual, |pane, _, cx| {
                pane.height = px(175.);
                cx.notify();
            })
            .unwrap();
        settle(&mut visual);
        let (card, _, _, _, _, send) = read_bounds(&mut visual);
        let above = visual
            .debug_bounds("conversation-above")
            .expect("missing debug bounds for conversation-above");
        assert!(
            above.size.height >= px(t.size.icon_button) - tol,
            "conversation-above shrunk below icon_button: {:?}",
            above.size.height
        );
        assert!(
            send.top() >= card.top() - tol && send.bottom() <= card.bottom() + tol,
            "send {send:?} clipped past 175 px card {card:?}"
        );

        // At 250 px with a multi-line dropped-images notice naming three long
        // files, `conversation-note` scrolls within the card instead of clipping.
        window
            .update(&mut visual, |pane, _, cx| {
                pane.height = px(250.);
                pane.conversation.update(cx, |c, cx| {
                    c.dropped_images_notice = Some(
                        "Attach these images again: quarterly-architecture-comparison-diagram-revision-42.png, production-latency-histogram-before-and-after-migration.png, desktop-composer-overflow-verification-screenshot-250px.png"
                            .to_owned(),
                    );
                    cx.notify();
                });
                cx.notify();
            })
            .unwrap();
        settle(&mut visual);
        let (card, _, _, _, _, send) = read_bounds(&mut visual);
        let note = visual
            .debug_bounds("conversation-note")
            .expect("missing debug bounds for conversation-note");
        assert!(
            note.bottom() <= card.bottom() + tol && send.bottom() <= card.bottom() + tol,
            "conversation-note {note:?} or send {send:?} escaped 250 px card {card:?}"
        );

        visual.update(|_, cx| {
            conv.update(cx, |c, cx| {
                c.visible.set(false);
                c.set_active(false, cx);
            });
        });
        close_window(&mut visual, window);
        visual.run_until_parked();
        drop(core);
    }
}

#[gpui::test]
fn a_quick_view_worked_beside_covers_only_the_thread_it_lies_over(cx: &mut gpui::TestAppContext) {
    use gpui::{Bounds, point, size};
    let window = gpui::WindowId::from(1u64);
    let visible = Rc::new(Cell::new(true));
    let rect = |x: f32, y: f32| Bounds::new(point(px(x), px(y)), size(px(300.), px(200.)));
    // Where the pad lies as last measured, moved after the cover was set.
    let panel = Rc::new(Cell::new(None));
    let lies = panel.clone();
    cx.update(|cx| {
        ReadCover::set(
            window,
            true,
            None,
            Some(Rc::new(move || lies.get().into_iter().collect())),
            cx,
        );
        // Not measured yet: covered.
        assert!(ReadCover::covers(window, &visible, Some(rect(0., 0.)), cx));
        panel.set(Some(rect(400., 400.)));
        // The pad over the bottom of the thread hides its latest message.
        assert!(ReadCover::covers(
            window,
            &visible,
            Some(rect(350., 350.)),
            cx
        ));
        // Beside it, the thread is in plain sight.
        assert!(!ReadCover::covers(window, &visible, Some(rect(0., 0.)), cx));
        // Moved over it since, as in a resize: where it lies now counts.
        panel.set(Some(rect(0., 0.)));
        assert!(ReadCover::covers(window, &visible, Some(rect(0., 0.)), cx));
        // Where the thread lies is not known yet: covered.
        assert!(ReadCover::covers(window, &visible, None, cx));
        // Two panels apart cover only what lies under each.
        ReadCover::set(
            window,
            true,
            None,
            Some(Rc::new(move || vec![rect(0., 400.), rect(800., 0.)])),
            cx,
        );
        assert!(!ReadCover::covers(
            window,
            &visible,
            Some(rect(400., 200.)),
            cx
        ));
        assert!(ReadCover::covers(
            window,
            &visible,
            Some(rect(900., 100.)),
            cx
        ));
        // Settings, or a quick view with the keys, covers the whole window.
        ReadCover::set(window, true, None, None, cx);
        assert!(ReadCover::covers(window, &visible, Some(rect(0., 0.)), cx));
        ReadCover::set(window, false, None, None, cx);
        assert!(!ReadCover::covers(
            window,
            &visible,
            Some(rect(350., 350.)),
            cx
        ));
    });
}

#[test]
fn receive_reports_changes_and_text_invalidation_without_cloning() {
    let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
    let origin = connection.identity().clone();
    let client = stored::Client::new(connection, &origin, Kind::Response, "1".into()).unwrap();
    let mut stored = Stored::new(client, Kind::Response);

    // First page always marks changed.
    let first = stored.receive(page(&[1, 2, 3], Some("c1")));
    assert!(first.changed);
    assert!(!first.reset_earlier);

    // Identical poll brings no change.
    let repeat = stored.receive(page(&[1, 2, 3], Some("c1")));
    assert!(!repeat.changed);
    assert!(repeat.text_changed.is_empty());

    // Text update on an existing ID flags changed and invalidates that ID.
    let mut edited = page(&[1, 2, 3], Some("c1"));
    if let Body::Message { text, .. } = &mut edited.entries[1].body {
        *text = "updated body".into();
    }
    let edit_res = stored.receive(edited);
    assert!(edit_res.changed);
    assert_eq!(edit_res.text_changed, vec![2]);

    // Disjoint page resets earlier entries and signals cache pruning.
    let shifted = stored.receive(page(&[3, 4], Some("c2")));
    assert!(shifted.changed);
    assert_eq!(stored.earlier.len(), 2);
    let gap = stored.receive(page(&[100, 101], Some("c99")));
    assert!(gap.changed);
    assert!(gap.reset_earlier);
    assert!(stored.earlier.is_empty());
}

#[gpui::test]
fn per_message_markdown_cache_reuses_ast_and_invalidates_on_update(cx: &mut gpui::TestAppContext) {
    let visible = Rc::new(Cell::new(true));
    let (window, mut visual) = crate::desktop::views::test_core::open_window(cx, |window, cx| {
        Conversation::unbound(visible.clone(), window, cx)
    });
    let long_msg =
        "line one\nline two\nline three\nline four\nline five\nline six\nline seven\n**bold**";
    window
        .update(cx, |conversation, _window, _cx| {
            // Short / full cache hit returns identical Rc allocation.
            let a = conversation.blocks(BodyKey::Stored(7), "hello **world**");
            let b = conversation.blocks(BodyKey::Stored(7), "hello **world**");
            assert!(Rc::ptr_eq(&a, &b));

            // Folded preview is cached without parsing full text until requested.
            let f1 = conversation
                .folded_blocks(BodyKey::Stored(8), long_msg)
                .expect("long message folds");
            let f2 = conversation
                .folded_blocks(BodyKey::Stored(8), long_msg)
                .expect("folded preview cached");
            assert!(Rc::ptr_eq(&f1, &f2));
            assert!(
                conversation
                    .parsed_bodies
                    .borrow()
                    .get(&BodyKey::Stored(8))
                    .is_some_and(|entry| entry.full.is_none())
            );

            // Invalidation drops the cached entry so updated text re-parses.
            conversation.invalidate_stored_bodies(&[7]);
            let c = conversation.blocks(BodyKey::Stored(7), "hello *changed*");
            assert!(!Rc::ptr_eq(&a, &c));
        })
        .unwrap();
    crate::desktop::views::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn more_cells_than_a_message_points_at_hold_send_and_say_so(cx: &mut gpui::TestAppContext) {
    let visible = Rc::new(Cell::new(true));
    let (window, mut visual) = crate::desktop::views::test_core::open_window(cx, |window, cx| {
        Conversation::unbound(visible.clone(), window, cx)
    });
    let place = |rows: usize| stored::Anchor {
        revision_id: Some("rev".into()),
        sheet: Some(stored::SheetAnchor {
            tab_id: "tab".into(),
            row_ids: (0..rows).map(|row| row.to_string()).collect(),
            column_ids: (0..10).map(|column| column.to_string()).collect(),
        }),
        label: Some("Runs!A1:J11".into()),
        ..stored::Anchor::default()
    };
    window
        .update(cx, |c, _, cx| {
            c.field.update(cx, |f, cx| f.set_value("Why these?", cx));
            c.set_context("builder".into(), Some(place(11)), false, cx);
            assert_eq!(
                c.place_note().as_deref(),
                Some("A message can point at 100 cells.")
            );
            assert!(!c.can_send(cx));
            c.set_context("builder".into(), Some(place(10)), false, cx);
            assert!(c.place_note().is_none());
            assert!(c.can_send(cx));
        })
        .unwrap();
    crate::desktop::views::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn retained_conversations_lru_evicts_oldest_disposable_and_protects_drafts(
    cx: &mut gpui::TestAppContext,
) {
    let visible = Rc::new(Cell::new(true));
    let (window, mut visual) = crate::desktop::views::test_core::open_window(cx, |window, cx| {
        Conversation::unbound(visible.clone(), window, cx)
    });
    window
        .update(cx, |_root, window, cx| {
            let mut cache = RetainedConversations::new(2);
            let make = |window: &mut Window, cx: &mut App| {
                cx.new(|cx| Conversation::unbound(visible.clone(), window, cx))
            };
            let c1 = make(window, cx);
            let c2 = make(window, cx);
            let c3 = make(window, cx);
            let c4 = make(window, cx);

            // Insert c1, c2; touch c1 so c2 becomes LRU.
            cache.insert("k1".into(), c1.clone(), None, |e| *e == c1, cx);
            cache.insert("k2".into(), c2.clone(), None, |e| *e == c2, cx);
            assert!(cache.get("k1", |_| false, cx).is_some());

            // Inserting c3 evicts c2 (oldest untouched), keeping c1 and c3.
            cache.insert("k3".into(), c3.clone(), None, |e| *e == c3, cx);
            assert_eq!(cache.len(), 2);
            assert!(cache.get("k2", |_| false, cx).is_none());
            assert!(cache.get("k1", |_| false, cx).is_some());
            assert!(cache.get("k3", |_| false, cx).is_some());

            // Give c1 an unsent draft; inserting c4 must NOT evict c1 (evicts c3 instead).
            c1.update(cx, |c, cx| {
                c.field.update(cx, |f, cx| f.set_value("unsent draft", cx));
            });
            // Touch c3 so c1 is older by LRU clock, proving draft protection overrides age.
            assert!(cache.get("k3", |_| false, cx).is_some());
            cache.insert("k4".into(), c4.clone(), None, |e| *e == c4, cx);
            assert_eq!(cache.len(), 2);
            assert!(
                cache.get("k1", |_| false, cx).is_some(),
                "unfinished draft must never be evicted"
            );
            assert!(
                cache.get("k3", |_| false, cx).is_none(),
                "oldest disposable entry should be evicted"
            );
            assert!(cache.get("k4", |_| false, cx).is_some());

            // Protects unconfirmed stored-message redelivery (request ID must survive eviction pressure)
            // and pane-local sent messages (non-reconstructible feedback/Sheets history).
            let c5 = make(window, cx);
            let (_dir, connection) =
                crate::roster::content::tests::provider_joined("evict-redeliv");
            let origin = connection.identity().clone();
            let client =
                stored::Client::new(connection, &origin, Kind::Response, "1".into()).unwrap();
            c4.update(cx, |c, _| {
                let mut stored = Stored::new(client, Kind::Response);
                stored.redelivery.insert(
                    42,
                    Redelivery::Unconfirmed {
                        request: "req-42".into(),
                        since: std::time::Instant::now(),
                        refusal: None,
                    },
                );
                c.stored = Some(stored);
            });
            c5.update(cx, |c, _| {
                c.messages.push(Message::local(
                    "sent-1".into(),
                    Some(Via::Owner),
                    "sent sheet feedback".into(),
                    None,
                    1.0,
                    Delivery::Sent,
                ));
            });
            cache.insert("k5".into(), c5.clone(), None, |e| *e == c5, cx);
            // All three (c1 draft, c4 unconfirmed redelivery, c5 pane-local sent) stay protected.
            assert_eq!(cache.len(), 3);
            assert!(cache.get("k1", |_| false, cx).is_some());
            assert!(cache.get("k4", |_| false, cx).is_some());
            assert!(cache.get("k5", |_| false, cx).is_some());

            // Once c1's draft is cleared, revisiting another key via cache hit trims excess back to cap.
            c1.update(cx, |c, cx| {
                c.field.update(cx, |f, cx| f.clear(cx));
            });
            assert!(cache.get("k4", |_| false, cx).is_some());
            assert_eq!(cache.len(), 2);
            assert!(
                cache.get("k1", |_| false, cx).is_none(),
                "disposable overflow entry should be trimmed on cache hit"
            );
            assert!(cache.get("k4", |_| false, cx).is_some());
            assert!(cache.get("k5", |_| false, cx).is_some());
        })
        .unwrap();
    crate::desktop::views::test_core::close_window(&mut visual, window);
}
