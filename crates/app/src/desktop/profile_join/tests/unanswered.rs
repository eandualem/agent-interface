//! A join Core can't take on yet: the page says so, and asks again by itself.

use super::*;

const SAID: &str = "The service is still starting.";

#[gpui::test]
fn a_join_not_through_yet_is_not_said_to_be_asking_its_home(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let not_yet = json!({
        "schema_version": 4, "request_id": "__REQ_ID__", "seq": 2, "type": "result",
        "action": "join_profile", "status": "action_required", "code": "service_unavailable",
        "message": SAID, "data": {}, "completed_steps": ["preflight"], "retry": "same_request",
    });
    let (client, capture) = fake_setup_cli(dir.path(), &[(3, not_yet), approval_required_reply()]);
    let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
    let line = |view: &Pane| view.words().unwrap().1.to_string();
    // Before its answer, it is on its way.
    join_by_code_and(
        &pane,
        |view, _| assert_eq!(line(view), "Asking its home."),
        cx,
    );
    pane.read_with(cx, |view, _| {
        assert!(view.join_live());
        assert_eq!(
            line(view),
            "It isn\u{2019}t through yet. It is asked again by itself."
        );
        assert_eq!(view.note.as_deref(), Some(SAID));
    });

    // As it says: nobody presses anything.
    cx.executor().advance_clock(ASK_AGAIN);
    cx.run_until_parked();
    assert_eq!(read_captured(&capture).len(), 2);
    pane.read_with(cx, |view, _| {
        assert!(matches!(view.stage, Stage::Waiting(_)));
        assert!(line(view).starts_with("Waiting for approval"));
    });
}
