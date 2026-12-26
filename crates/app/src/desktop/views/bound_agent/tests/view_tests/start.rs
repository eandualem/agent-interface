use super::*;

#[gpui::test]
fn a_card_clears_its_start_notice_once_the_agent_runs(cx: &mut gpui::TestAppContext) {
    use crate::desktop::views::team_notices::tests::{listed, roster, take};
    use std::time::Instant;

    let inspect = format!("/api/agents/builder/inspect?expected_registration_id={REG}");
    let mut agent = inspect_builder();
    agent["state"] = json!("offline");
    agent["online"] = json!(false);
    let mut harness = BoundViewHarness::open(
        "card-start-ready",
        bound_agent_view(),
        |core| {
            core.route("GET", &inspect, FakeReply::ok(agent.clone()));
            core.route("GET", "/api/agents", roster_builder("offline"));
            let ready = json!({
                "ok": true, "session": "builder", "already_existed": false, "ready": "ready"
            });
            core.route("POST", "/api/agents/builder/start", FakeReply::ok(ready));
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        let card = pane.bound_agent.as_ref().unwrap().read(cx);
        pane.agents.stopped("builder") && card.snapshot.is_some()
    });
    harness.read(|pane, _| pane.agents.stop_updates());
    harness.draw();

    agent["state"] = json!("idle");
    agent["online"] = json!(true);
    harness.core.route("GET", &inspect, FakeReply::ok(agent));
    let since = harness.core.request_cursor();
    harness.click("bound-agent-start");
    let request = harness.drive_until_request(since, "POST", "/api/agents/builder/start");
    harness.wait_until(|pane, cx| {
        let card = pane.bound_agent.as_ref().unwrap().read(cx);
        !card.action_in_flight && card.snapshot.as_ref().is_some_and(|a| a.state == "idle")
    });
    harness.draw();
    let shown = harness.read(|pane, cx| {
        let card = pane.bound_agent.as_ref().unwrap().read(cx);
        card.selection.borrow().texts().remove(0)
    });
    assert_eq!(shown, "Starting builder…");

    let running = roster(Instant::now(), &[listed("builder", REG, "idle")]);
    harness.update(|pane, _, cx| take(pane, running, cx));
    harness.visual.run_until_parked();
    harness.draw();
    assert!(harness.visual.debug_bounds("bound-agent-stop").is_some());
    let dismiss = harness.visual.debug_bounds("bound-agent-notice-dismiss");
    assert!(dismiss.is_none());
    assert_eq!(request.json(), json!({ "resume": false, "wait": true }));
    harness.finish();
}
