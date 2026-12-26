use super::*;

fn close_pending(reply: FakeReply, cx: &mut gpui::TestAppContext) -> BoundViewHarness {
    let path = "/api/agents/coord/restart";
    let mut harness = open_still(
        "team-close-pending",
        |core| core.enqueue("POST", path, reply),
        cx,
    );
    // The test dispatcher runs the POST when we yield. Close the line first.
    harness.update(|pane, _, cx| {
        pane.run_team_action("coord".into(), None, RESTART, cx);
        assert_eq!(lines(pane), [RESTARTING]);
        pane.team_notices.dismiss(COORD);
        assert!(lines(pane).is_empty());
        assert!(pane.has_unfinished_work(cx), "the request is still out");
    });
    answered(&mut harness, "coord");
    assert!(
        harness
            .core
            .requests()
            .iter()
            .any(|r| r.method == "POST" && r.path == path)
    );
    harness
}

#[gpui::test]
fn a_closed_restart_stays_closed_and_asks_no_history(cx: &mut gpui::TestAppContext) {
    let taken = FakeReply::json(202, json!({ "id": 7, "status": "pending" }));
    let mut harness = close_pending(taken, cx);
    let after_answer = harness.read(|pane, _| lines(pane));
    harness.core.route("GET", HISTORY, ended("completed", None));
    read_on(&mut harness, &coord("idle"));
    assert_eq!((after_answer, questions(&harness)), (vec![], 0));
    says(&harness, &[], "after the roster read");
    harness.finish();
}

#[gpui::test]
fn a_refusal_leaves_a_closed_restart_closed(cx: &mut gpui::TestAppContext) {
    let refused = FakeReply::refused(409, "restart_refused", "Its folder is gone.");
    let harness = close_pending(refused, cx);
    says(&harness, &[], "refused");
    harness.finish();
}
