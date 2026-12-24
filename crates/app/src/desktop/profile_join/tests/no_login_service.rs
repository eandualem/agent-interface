//! Joining where no login service can run, as in WSL without systemd: Core
//! asks for a new request once its service was started another way.

use super::*;

#[gpui::test]
fn cores_way_on_is_said_and_starting_again_joins_anew(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let said = "No login service runs here. Start Core with agent-interface up --detach.";
    let refused = json!({
        "schema_version": 4,
        "request_id": "__REQ_ID__",
        "seq": 2,
        "type": "result",
        "action": "join_profile",
        "status": "action_required",
        "code": "service_unavailable",
        "message": said,
        "data": {},
        "completed_steps": ["preflight"],
        "retry": "new_request"
    });
    let (client, capture) = fake_setup_cli(dir.path(), &[(3, refused), joined_reply()]);
    let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
    cx.refresh().unwrap();
    cx.run_until_parked();
    join_by_code(&pane, cx);
    pane.read_with(cx, |view, _| {
        assert!(!view.join_live() && view.retry.is_none());
        let Stage::Ended { note, .. } = &view.stage else {
            panic!("the join goes on");
        };
        assert_eq!(note.as_ref(), said);
    });

    pane.update(cx, |view, cx| view.start_over(cx));
    join_by_code(&pane, cx);
    pane.read_with(cx, |view, _| assert_eq!(view.joined(), Some("Team")));
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
    assert_eq!(sent[0]["join"], sent[1]["join"]);
}
