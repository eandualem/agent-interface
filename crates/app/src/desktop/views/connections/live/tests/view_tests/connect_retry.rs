//! Try again on a request Core refused, while Core has stopped answering.

use super::*;
use crate::desktop::views::test_core::wait_until;

const STREAM: &str = "/api/stream?kinds=peer.connections.changed,resync";
const REQUESTS: &str = "/api/peer-connections/requests";

#[gpui::test]
fn a_refusal_keeps_its_reason_until_try_again_can_send(cx: &mut gpui::TestAppContext) {
    let target_id = "v1:9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f9f";
    let mut harness = open_connections(
        "conn-retry-offline",
        |core| {
            core.route(
                "POST",
                REQUESTS,
                FakeReply::refused(409, "conflict", "Already connected to this peer."),
            );
        },
        cx,
    );
    let since = harness.core.requests().len();
    harness.update(|pane, window, cx| {
        pane.open_connect(window, cx);
        let conn = pane.connections.clone().unwrap();
        conn.update(cx, |p, cx| {
            p.input.update(cx, |f, cx| f.set_value(target_id, cx));
            p.submit_live_form(window, cx);
        });
    });
    harness.drive_until_request(since, "POST", REQUESTS);
    harness.wait_until(|pane, cx| {
        let c = pane.connections.as_ref().unwrap().read(cx);
        !c.live.sending && c.connect_failure.is_some()
    });
    let popover = |harness: &BoundViewHarness| {
        harness.read(|pane, cx| {
            let c = pane.connections.as_ref().unwrap().read(cx);
            (
                c.connect_failure.clone(),
                c.connecting(),
                c.input.read(cx).value().to_string(),
                c.live.retry.is_some(),
            )
        })
    };
    let refused = popover(&harness);
    assert_eq!(refused.2, target_id);

    // Core stops answering: Try again is off, and a press does nothing.
    harness.core.route("GET", STREAM, FakeReply::raw(503, ""));
    harness.core.end_streams(STREAM);
    harness.wait_until(|pane, cx| {
        let c = pane.connections.as_ref().unwrap().read(cx);
        !c.live.stream_ok && c.live.snapshot.is_some()
    });
    harness.draw();
    let since = harness.core.requests().len();
    harness.click("connect-retry");
    assert_eq!(popover(&harness), refused);
    assert_eq!(harness.posts(since), 0);

    // Once Core answers again, the same press sends the request again, once.
    harness.core.unroute("GET", STREAM);
    // The app waits 3 s before it connects again.
    let answers = |pane: &crate::desktop::views::ViewPane, cx: &gpui::App| {
        let live = &pane.connections.as_ref().unwrap().read(cx).live;
        live.stream_ok && !live.reading && live.status.is_none()
    };
    let limit = std::time::Duration::from_secs(15);
    wait_until(&mut harness.visual, harness.window, limit, answers);
    harness.draw();
    let since = harness.core.requests().len();
    harness.click("connect-retry");
    harness.drive_until_request(since, "POST", REQUESTS);
    harness.wait_until(|pane, cx| {
        let c = pane.connections.as_ref().unwrap().read(cx);
        !c.live.sending && c.connect_failure.is_some()
    });
    assert_eq!(harness.posts(since), 1);
    harness.finish();
}

/// The reply to the first try of a revise was lost. That the home moves is said
/// of the next one alone.
#[gpui::test]
fn a_revise_tried_again_while_the_home_moves_may_have_been_sent(cx: &mut gpui::TestAppContext) {
    let path =
        format!("/api/peer-connections/{GEN_ID}/messages/0190c3a2c1107a3b8c9d0e1f2a3b4c60/review");
    let lost = |core: &FakeCore| core.route("POST", &path, FakeReply::raw(503, ""));
    let mut harness = open_connections("conn-revise-moves", lost, cx);
    select_example_peer(&mut harness);
    let since = harness.core.requests().len();
    harness.update(|pane, window, cx| {
        let conn = pane.connections.clone().unwrap();
        conn.update(cx, |p, cx| {
            let history = p.live.snapshot.as_ref().unwrap().history.as_ref();
            let message = history.unwrap().items[0].clone();
            p.show_form(Form::Revise(message), window, cx);
            p.input
                .update(cx, |f, cx| f.set_value("Say which version.", cx));
            p.submit_live_form(window, cx);
        });
    });
    let answered = |harness: &mut BoundViewHarness| {
        harness.wait_until(|pane, cx| {
            let c = pane.connections.as_ref().unwrap().read(cx);
            let failed = c.live.retry.as_ref().is_some_and(|r| r.error.is_some());
            !c.live.sending && failed
        });
        harness.read(|pane, cx| {
            let live = &pane.connections.as_ref().unwrap().read(cx).live;
            live.retry.as_ref().unwrap().error.clone().unwrap()
        })
    };
    answered(&mut harness);

    let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
    harness.core.route("POST", &path, moving);
    harness.update(|pane, _, cx| {
        let conn = pane.connections.clone().unwrap();
        conn.update(cx, |p, cx| p.send_live(cx));
    });
    let said = answered(&mut harness);
    assert_eq!(harness.posts(since), 2);
    assert!(said.contains("May have been sent"), "{said}");
    assert!(!said.contains("didn\u{2019}t go through"), "{said}");
    harness.finish();
}

/// The update stream closes in the pause, which is not said here: what was read
/// stays as of its time, isn't called live, and nothing is sent.
#[gpui::test]
fn while_the_home_moves_the_records_are_as_last_read(cx: &mut gpui::TestAppContext) {
    let mut harness = open_connections("conn-home-moves", |_| {}, cx);
    let live = |pane: &crate::desktop::views::ViewPane, cx: &gpui::App| {
        let c = pane.connections.as_ref().unwrap().read(cx);
        (c.live.stream_ok, c.can_send_again(), c.live.status.clone())
    };
    harness.wait_until(|pane, cx| live(pane, cx) == (true, true, None));

    harness.core.set_away(true);
    // The app waits 3 s before it opens the stream again, which says why.
    let limit = std::time::Duration::from_secs(15);
    wait_until(&mut harness.visual, harness.window, limit, |pane, cx| {
        live(pane, cx) == (false, false, None)
    });
    harness.draw();
    assert!(harness.read(|pane, cx| {
        let c = pane.connections.as_ref().unwrap().read(cx);
        c.live.snapshot.is_some() && c.header_note().is_some()
    }));

    harness.core.set_away(false);
    wait_until(&mut harness.visual, harness.window, limit, |pane, cx| {
        live(pane, cx) == (true, true, None)
    });
    harness.finish();
}

/// 'Older messages' pressed in the pause is answered where the person pressed it. It
/// is no word on the stream, so the pane doesn't say that its updates stopped.
#[gpui::test]
fn older_messages_asked_for_while_the_home_moves_say_why(cx: &mut gpui::TestAppContext) {
    let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
    let older = format!("/api/peer-connections/{GEN_ID}/history?");
    let setup = |core: &FakeCore| core.route_prefix("GET", &older, moving);
    let mut harness = open_connections("conn-older-moves", setup, cx);
    select_example_peer(&mut harness);
    harness.update(|pane, _, cx| {
        let conn = pane.connections.clone().unwrap();
        conn.update(cx, |p, cx| {
            let history = p.live.snapshot.as_mut().unwrap().history.as_mut();
            history.unwrap().older = Some("cursor".into());
            p.live_older(cx);
            assert!(p.live.older_loading);
        });
    });
    harness.wait_until(|pane, cx| {
        let live = &pane.connections.as_ref().unwrap().read(cx).live;
        !live.older_loading
    });
    harness.read(|pane, cx| {
        let live = &pane.connections.as_ref().unwrap().read(cx).live;
        assert_eq!(live.status, None);
        let said = live.notice.as_ref().map(|notice| notice.text.as_str());
        assert!(said.is_some_and(|said| said.contains("can\u{2019}t be shown now")));
    });
    harness.finish();
}
