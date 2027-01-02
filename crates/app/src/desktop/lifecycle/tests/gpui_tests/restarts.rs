use super::*;
use serde_json::json;

const FAILURE: &str = "coder in panel: No room.";

fn failure_queued(cx: &mut TestAppContext) -> (BrowserHarness, VisualTestContext) {
    let mut snapshot = coder_snapshot("busy", None);
    snapshot.states.insert("writer".into(), "busy".into());
    let (harness, mut vcx) = BrowserHarness::start(Some("panel"), true, snapshot, cx);
    let server = harness.server.as_ref().unwrap();
    server.route("POST", "/api/agents/coder/restart", taken(7));
    choose_restart(&harness, &mut vcx);
    harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());

    // Move only the clock. The executor's advance_clock would also drain
    // the window's tasks, consuming the answer before the next request.
    let failed = listed(7, "failed", Some("No room."));
    server.route(
        "GET",
        RESTARTS,
        FakeReply::ok(json!({ "items": [failed], "next_cursor": null })),
    );
    vcx.dispatcher
        .scheduler()
        .clock()
        .advance(std::time::Duration::from_secs(5));
    while !server.requests().iter().any(|req| req.path == RESTARTS) {
        assert!(vcx.executor().tick(), "history was never read");
    }
    assert_eq!(said(&harness, &vcx).as_deref(), Some("Restarting coder…"));
    (harness, vcx)
}

fn reconnect(harness: &BrowserHarness, vcx: &mut VisualTestContext) {
    let server = harness.server.as_ref().unwrap();
    // Same profile and roster, but the retry uses a fresh handshake.
    let fresh = server.profile().connect().unwrap();
    harness
        .window
        .update(vcx, |browser, _, _| {
            let model = browser.layout.as_ref().unwrap().model();
            let space = model.workspace().unwrap();
            let (key, _) = browser.workspace_rosters.get_mut(&space.id).unwrap();
            browser.workspace_profiles.expire_connection(key);
            *key = fresh.connection_key();
            assert!(browser.workspace_profiles.bind(space, fresh));
            // Finish the binding change before the menu replaces its notice.
            browser.retire_profile_panes();
        })
        .unwrap();
}

fn restart_while_failure_queued(
    next: &str,
    reply: FakeReply,
    fresh: bool,
    cx: &mut TestAppContext,
) -> (BrowserHarness, VisualTestContext, Option<String>) {
    let (harness, mut vcx) = failure_queued(cx);
    if fresh {
        reconnect(&harness, &mut vcx);
    }
    let server = harness.server.as_ref().unwrap();
    let held = server.enqueue_held("POST", &format!("/api/agents/{next}/restart"), reply);
    restart_agent(&harness, &mut vcx, next);
    held.wait_arrived();
    vcx.run_until_parked();
    let waiting = said(&harness, &vcx);
    held.release();
    harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
    (harness, vcx, waiting)
}

#[gpui::test]
fn restart_reply_queued_before_the_next_request_only_speaks_for_its_agent(cx: &mut TestAppContext) {
    for next in ["writer", "coder"] {
        let (harness, mut vcx, waiting) = restart_while_failure_queued(next, taken(8), false, cx);
        let server = harness.server.as_ref().unwrap();
        let history = json!({ "items": [listed(8, "completed", None)], "next_cursor": null });
        server.route(
            "GET",
            &format!("/api/agents/{next}/restarts?limit=10&cursor=start"),
            FakeReply::ok(history),
        );
        let finished = asked_again(&harness, &mut vcx);
        harness.close(&mut vcx);

        let notices = (waiting.as_deref(), finished.as_deref());
        if next == "coder" {
            assert_eq!(notices, (Some("Restarting coder…"), None));
        } else {
            assert_eq!(notices, (Some(FAILURE), Some(FAILURE)));
        }
    }
}

#[gpui::test]
fn restart_reply_after_reconnecting_and_a_refusal_comes_from_a_fresh_read(cx: &mut TestAppContext) {
    let refusal = "The machine is offline.";
    let reply = FakeReply::refused(409, "conflict", refusal);
    let (harness, mut vcx, waiting) = restart_while_failure_queued("coder", reply, true, cx);
    assert_eq!(waiting.as_deref(), Some("Restarting coder…"));
    let answer = format!("coder in panel: {refusal}");
    assert_eq!(said(&harness, &vcx), Some(answer));

    // Core never took another restart, so job 7 still needs an answer.
    let server = harness.server.as_ref().unwrap();
    let since = server.request_cursor();
    let finished = asked_again(&harness, &mut vcx);
    assert!(
        server.requests()[since..]
            .iter()
            .any(|req| req.path == RESTARTS)
    );
    assert_eq!(finished.as_deref(), Some(FAILURE));
    harness.close(&mut vcx);
}

/// Check the menu's busy state and exercise the press handler even if the
/// item is disabled, so a queued press must also respect the pending action.
fn press_coder(harness: &BrowserHarness, vcx: &mut VisualTestContext, action: AgentAction) -> bool {
    harness
        .window
        .update(vcx, |browser, window, cx| {
            browser.open_agent_menu("coder", None, point(px(80.0), px(120.0)), window, cx);
            let menu = browser.agent_menu.as_ref().unwrap();
            let (busy, ticket) = (menu.in_flight.any(), menu.ticket.clone());
            browser.agent_action(&ticket, action, window, cx);
            busy
        })
        .unwrap()
}

#[gpui::test]
fn reconnect_keeps_the_original_restart_in_flight(cx: &mut TestAppContext) {
    let (harness, mut vcx) =
        BrowserHarness::start(Some("panel"), true, coder_snapshot("busy", None), cx);
    let server = harness.server.as_ref().unwrap();
    let path = "/api/agents/coder/restart";
    let held = server.enqueue_held("POST", path, taken(8));
    server.route(
        "POST",
        path,
        FakeReply::refused(409, "conflict", "Already restarting."),
    );
    choose_restart(&harness, &mut vcx);
    held.wait_arrived();
    reconnect(&harness, &mut vcx);
    let busy = press_coder(&harness, &mut vcx, AgentAction::Restart { resume: false });
    held.release();
    harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
    let posts = server
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.path == path)
        .count();
    let history = json!({ "items": [listed(8, "failed", Some("No room."))], "next_cursor": null });
    server.route("GET", RESTARTS, FakeReply::ok(history));
    let finished = asked_again(&harness, &mut vcx);
    harness.close(&mut vcx);
    assert_eq!((busy, posts, finished.as_deref()), (true, 1, Some(FAILURE)));
}

#[gpui::test]
fn reconnect_keeps_a_queued_restart_failure_from_replacing_stop(cx: &mut TestAppContext) {
    let (harness, mut vcx) = failure_queued(cx);
    reconnect(&harness, &mut vcx);
    let server = harness.server.as_ref().unwrap();
    let stopped = FakeReply::ok(json!({"session": "coder", "ok": true}));
    let held = server.enqueue_held("POST", "/api/agents/coder/stop", stopped);
    assert!(!press_coder(&harness, &mut vcx, AgentAction::Stop));
    held.wait_arrived();
    vcx.run_until_parked();
    let waiting = said(&harness, &vcx);
    held.release();
    harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
    let finished = asked_again(&harness, &mut vcx);
    harness.close(&mut vcx);
    assert_eq!(
        (waiting.as_deref(), finished.as_deref()),
        (Some("Stopping coder…"), Some(FAILURE))
    );
}
