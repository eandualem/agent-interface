use super::*;

#[gpui::test]
fn team_shows_why_the_cli_exited_before_coming_online(cx: &mut gpui::TestAppContext) {
    const WHY: &str = "The CLI exited with status 17.";
    let mut harness = open_still(
        "team-start-exited",
        |core| {
            core.route_fn("POST", "/api/agents/worker/start", |request| {
                if request.json()["wait"] == true {
                    FakeReply::ok(json!({ "ok": false, "ready": "exited", "reason": WHY }))
                } else {
                    FakeReply::ok(json!({
                        "ok": true, "session": "worker", "already_existed": false,
                        "ready": "not_waited"
                    }))
                }
            });
        },
        cx,
    );

    let notices = [false, true].map(|resume| {
        ask(&mut harness, "worker", TeamAgentAction::Start { resume });
        answered(&mut harness, "worker");
        read_on(&mut harness, &agents());
        harness.read(|pane, _| lines(pane))
    });
    let reason = format!("worker: {WHY}");
    assert_eq!(notices, [vec![reason.clone()], vec![reason]]);
    harness.finish();
}
