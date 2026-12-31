//! Joining where no login service can run, as in WSL without systemd: Core
//! asks for a new request once its service was started another way.

use super::*;

const SAID: &str = "No login service runs here. Start Core with agent-interface up --detach.";

fn no_service_reply() -> (i32, serde_json::Value) {
    (
        3,
        json!({
            "schema_version": 4,
            "request_id": "__REQ_ID__",
            "seq": 2,
            "type": "result",
            "action": "join_profile",
            "status": "action_required",
            "code": "service_unavailable",
            "message": SAID,
            "data": {},
            "completed_steps": ["preflight"],
            "retry": "new_request"
        }),
    )
}

/// The join has ended with Core's own sentence.
fn assert_ended(view: &Pane) {
    assert!(!view.join_live() && view.retry.is_none());
    let Stage::Ended { note, .. } = &view.stage else {
        panic!("the join goes on");
    };
    assert_eq!(note.as_ref(), SAID);
}

#[gpui::test]
fn cores_way_on_is_said_and_starting_again_joins_anew(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (client, capture) = fake_setup_cli(dir.path(), &[no_service_reply(), joined_reply()]);
    let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
    cx.refresh().unwrap();
    cx.run_until_parked();
    join_by_code(&pane, cx);
    pane.read_with(cx, |view, _| assert_ended(view));

    pane.update(cx, |view, cx| view.start_over(cx));
    cx.refresh().unwrap();
    cx.run_until_parked();
    pane.read_with(cx, |view, cx| {
        assert!(view.code.as_ref().unwrap().0.read(cx).value() == "e".repeat(1_480));
    });
    // The restored code is selected, so pasting another replaces it.
    let replacement = "f".repeat(400);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(replacement.clone()));
    cx.simulate_keystrokes("secondary-v enter");
    cx.run_until_parked();
    pane.read_with(cx, |view, _| assert_eq!(view.joined(), Some("Team")));
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
    assert!(sent[1]["join"]["code"].as_str() == Some(replacement.as_str()));
}

/// Cancel or Back is pressed before Core has answered. The join never began,
/// so there is nothing to cancel, and Back leaves.
#[gpui::test]
fn a_join_given_up_on_its_way_ends_without_a_cancellation(cx: &mut gpui::TestAppContext) {
    for back in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (client, capture) = fake_setup_cli(dir.path(), &[no_service_reply()]);
        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        let left = std::rc::Rc::new(std::cell::Cell::new(false));
        let leaves = left.clone();
        let _sub = cx.update(|_, cx| cx.subscribe(&pane, move |_, _: &Back, _| leaves.set(true)));
        join_by_code_and(
            &pane,
            |view, cx| {
                // Its version was read: the join is on its way.
                view.sent.set(true).unwrap();
                if back {
                    view.back(cx);
                } else {
                    view.cancel(cx);
                }
                assert!(view.busy && view.cancelling && !left.get());
            },
            cx,
        );
        pane.read_with(cx, |view, _| assert_ended(view));
        assert_eq!(left.get(), back);
        if !back {
            pane.update(cx, |view, cx| view.start_over(cx));
            cx.refresh().unwrap();
            cx.run_until_parked();
            pane.read_with(cx, |view, cx| {
                assert!(view.code.as_ref().unwrap().0.read(cx).value().is_empty());
            });
        }
        assert_eq!(read_captured(&capture).len(), 1);
    }
}
