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

/// Core can take minutes to answer. The line says that the start goes on, until
/// the answer takes its place.
#[gpui::test]
fn a_start_without_an_answer_says_that_it_goes_on(cx: &mut gpui::TestAppContext) {
    const WHY: &str = "The agent's machine did not prepare the launch.";
    let mut harness = open_still("team-start-slow", |_| {}, cx);
    let refused = FakeReply::ok(json!({ "ok": false, "ready": "not_waited", "reason": WHY }));
    let path = "/api/agents/worker/start";
    let held = harness.core.enqueue_held("POST", path, refused);
    ask(&mut harness, "worker", START);
    held.wait_arrived();
    let pass = |harness: &mut BoundViewHarness, seconds| {
        let clock = harness.visual.executor();
        clock.advance_clock(std::time::Duration::from_secs(seconds));
        harness.visual.run_until_parked();
    };
    pass(&mut harness, 9);
    says(&harness, &["Starting worker…"], "at first");
    pass(&mut harness, 2);
    let still = "Still starting worker. This can take a few minutes.";
    says(&harness, &[still], "without an answer");
    held.release();
    answered(&mut harness, "worker");
    let why = format!("worker: {WHY}");
    says(&harness, &[&why], "answered");
    pass(&mut harness, 20);
    says(&harness, &[&why], "later");
    harness.finish();
}
