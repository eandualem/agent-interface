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
        !card.in_flight.any() && card.snapshot.as_ref().is_some_and(|a| a.state == "idle")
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

#[gpui::test]
fn a_card_says_that_an_unanswered_start_goes_on(cx: &mut gpui::TestAppContext) {
    let inspect = format!("/api/agents/builder/inspect?expected_registration_id={REG}");
    let mut agent = inspect_builder();
    agent["state"] = json!("offline");
    agent["online"] = json!(false);
    let mut harness = BoundViewHarness::open(
        "card-start-slow",
        bound_agent_view(),
        |core| {
            core.route("GET", &inspect, FakeReply::ok(agent));
            core.route("GET", "/api/agents", roster_builder("offline"));
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        let card = pane.bound_agent.as_ref().unwrap().read(cx);
        pane.agents.stopped("builder") && card.snapshot.is_some()
    });
    harness.read(|pane, _| pane.agents.stop_updates());
    harness.draw();
    let ready = json!({
        "ok": true, "session": "builder", "already_existed": false, "ready": "ready"
    });
    let path = "/api/agents/builder/start";
    let held = harness
        .core
        .enqueue_held("POST", path, FakeReply::ok(ready));
    harness.click("bound-agent-start");
    held.wait_arrived();
    let clock = harness.visual.executor();
    clock.advance_clock(std::time::Duration::from_secs(11));
    harness.visual.run_until_parked();
    let shown = harness.read(|pane, cx| {
        let card = pane.bound_agent.as_ref().unwrap().read(cx);
        card.notices.iter().next().map(|line| line.text.clone())
    });
    held.release();
    harness.wait_until(|pane, cx| !pane.bound_agent.as_ref().unwrap().read(cx).in_flight.any());
    let still = "Still starting builder. This can take a few minutes.";
    assert_eq!(shown.as_deref(), Some(still));
    harness.finish();
}

/// The answer to the start comes first, and is none to the stop.
#[gpui::test]
fn a_card_stops_an_agent_that_still_starts(cx: &mut gpui::TestAppContext) {
    use crate::desktop::views::team_notices::tests::{listed, roster, take};
    use std::time::Instant;

    let inspect = format!("/api/agents/builder/inspect?expected_registration_id={REG}");
    let mut agent = inspect_builder();
    agent["state"] = json!("offline");
    agent["online"] = json!(false);
    let mut harness = BoundViewHarness::open(
        "card-stop-starting",
        bound_agent_view(),
        |core| {
            core.route("GET", &inspect, FakeReply::ok(agent.clone()));
            core.route("GET", "/api/agents", roster_builder("offline"));
        },
        cx,
    );
    harness.wait_until(|pane, cx| {
        let card = pane.bound_agent.as_ref().unwrap().read(cx);
        pane.agents.stopped("builder") && card.snapshot.is_some()
    });
    harness.read(|pane, _| pane.agents.stop_updates());
    harness.draw();
    let ready = json!({
        "ok": true, "session": "builder", "already_existed": false, "ready": "ready"
    });
    let path = "/api/agents/builder/start";
    let start = harness
        .core
        .enqueue_held("POST", path, FakeReply::ok(ready));
    let path = format!("/api/agents/builder/stop?expected_registration_id={REG}");
    let stopped = FakeReply::ok(json!({ "ok": true, "session": "builder" }));
    let stop = harness.core.enqueue_held("POST", &path, stopped);
    harness.click("bound-agent-start");
    start.wait_arrived();

    agent["state"] = json!("idle");
    agent["online"] = json!(true);
    harness.core.route("GET", &inspect, FakeReply::ok(agent));
    let card = harness.read(|pane, _| pane.bound_agent.clone().unwrap());
    let running = roster(Instant::now(), &[listed("builder", REG, "idle")]);
    harness.update(|pane, _, cx| {
        take(pane, running, cx);
        card.update(cx, |card, cx| card.refresh(cx));
    });
    harness.wait_until(|_, cx| {
        let card = card.read(cx);
        card.snapshot.as_ref().is_some_and(|a| a.state == "idle")
    });
    harness.draw();
    let since = harness.core.request_cursor();
    harness.click("bound-agent-stop");
    let mut stale = listed("builder", REG, "idle");
    stale["state_source"] = json!("stale");
    let stale = roster(Instant::now(), &[stale]);
    harness.update(|pane, _, cx| take(pane, stale, cx));
    harness.visual.run_until_parked();
    harness.draw();
    harness.click("bound-agent-stop-confirm");
    harness.drive_until_request(since, "POST", &path);
    stop.wait_arrived();
    let shown = |harness: &BoundViewHarness| {
        harness.read(|_, cx| {
            let card = card.read(cx);
            let line = card.notices.iter().next().map(|line| line.text.clone());
            line.or(card.action_notice.clone()).unwrap_or_default()
        })
    };
    assert_eq!(shown(&harness), "Stopping builder…");
    start.release();
    harness.wait_until(|_, cx| !card.read(cx).in_flight.start_is_out());
    assert_eq!(shown(&harness), "Stopping builder…");
    stop.release();
    harness.wait_until(|_, cx| !card.read(cx).in_flight.any());
    assert_eq!(shown(&harness), "Stopped builder.");
    assert_eq!(harness.posts(since), 1);
    harness.finish();
}
