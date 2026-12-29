use super::*;
use serde_json::json;

const FAILURE: &str = "coder in panel: No room.";

fn restart_while_failure_queued(
    next: &str,
    reply: FakeReply,
    reconnect: bool,
    cx: &mut TestAppContext,
) -> (BrowserHarness, VisualTestContext, Option<String>) {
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
    server.route("GET", RESTARTS, FakeReply::ok(json!([failed])));
    vcx.dispatcher
        .scheduler()
        .clock()
        .advance(std::time::Duration::from_secs(5));
    while !server.requests().iter().any(|req| req.path == RESTARTS) {
        assert!(vcx.executor().tick(), "history was never read");
    }
    assert_eq!(said(&harness, &vcx).as_deref(), Some("Restarting coder…"));

    if reconnect {
        // Same profile and roster, but the retry uses a fresh handshake.
        let fresh = server.profile().connect().unwrap();
        harness
            .window
            .update(&mut vcx, |browser, _, _| {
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
        let history = json!([listed(8, "completed", None)]);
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
    assert_eq!(said(&harness, &vcx).as_deref(), Some(refusal));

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
