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

    // Core stops answering: Try again is dimmed, and a press does nothing.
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
