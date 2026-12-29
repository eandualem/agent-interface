use super::*;
use serde_json::json;

#[gpui::test]
fn restart_reply_queued_before_the_next_request_only_speaks_for_its_agent(cx: &mut TestAppContext) {
    for next in ["writer", "coder"] {
        let mut snapshot = coder_snapshot("busy", None);
        snapshot.states.insert("writer".into(), "busy".into());
        let (harness, mut vcx) = BrowserHarness::start(Some("panel"), true, snapshot, cx);
        let server = harness.server.as_ref().unwrap();
        server.route("POST", "/api/agents/coder/restart", taken(7));
        choose_restart(&harness, &mut vcx);
        harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());

        // Run the history read, leaving its answer queued for the window.
        let failed = listed(7, "failed", Some("No room."));
        server.route("GET", RESTARTS, FakeReply::ok(json!([failed])));
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(5));
        while !server.requests().iter().any(|req| req.path == RESTARTS) {
            assert!(vcx.executor().tick(), "history was never read");
        }
        assert_eq!(said(&harness, &vcx).as_deref(), Some("Restarting coder…"));

        let held = server.enqueue_held("POST", &format!("/api/agents/{next}/restart"), taken(8));
        restart_agent(&harness, &mut vcx, next);
        held.wait_arrived();
        vcx.run_until_parked();
        let waiting = said(&harness, &vcx);
        held.release();
        harness.wait_until(&mut vcx, |b| b.agent_actions_in_flight.is_empty());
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
            let failure = Some("coder in panel: No room.");
            assert_eq!(notices, (failure, failure));
        }
    }
}
