//! What Team and Plans say of the agents started, stopped and restarted there.

#[cfg(test)]
pub(super) mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Instant,
    };

    use agent_interface_model::{View, ViewKind};
    use agent_interface_roster::Snapshot;
    use gpui::{BorrowAppContext, Context};
    use serde_json::{Value, json};

    use crate::desktop::{
        agent_status::{self, Sources},
        views::{
            Data, TeamAgentAction, ViewPane,
            test_core::{BoundViewHarness, FakeCore, FakeReply},
        },
    };

    const WORKER: &str = "019a7b201f007a528b136c4d2e9f0a18";
    const HELPER: &str = "019a7b201f007a528b136c4d2e9f0a19";
    const COORD: &str = "019a7b201f007a528b136c4d2e9f0a17";
    const START: TeamAgentAction = TeamAgentAction::Start { resume: false };
    /// Each read of the roster asks for this once, and nothing else in these
    /// tests does. The agents Team reads for itself too.
    const ONCE_A_READ: &str = "/api/status/services";

    /// The lines the pane shows.
    pub(in crate::desktop::views) fn lines(pane: &ViewPane) -> Vec<String> {
        pane.team_notice.iter().cloned().collect()
    }

    /// An agent as the roster lists it.
    pub(in crate::desktop::views) fn listed(name: &str, registration: &str, state: &str) -> Value {
        json!({
            "name": name, "registration_id": registration, "runtime": "codex",
            "state": state, "online": state != "offline"
        })
    }

    /// A read of the roster that was asked for at `asked`.
    pub(in crate::desktop::views) fn roster(asked: Instant, agents: &[Value]) -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.update(json!({ "items": agents }).to_string().as_bytes());
        // A roster does not say yet when it was asked for.
        let _ = asked;
        snapshot
    }

    /// Take `snapshot` in, as one that the roster's worker read.
    pub(in crate::desktop::views) fn take(
        pane: &ViewPane,
        snapshot: Snapshot,
        cx: &mut Context<ViewPane>,
    ) {
        pane.agents.update(snapshot);
        cx.update_global::<Sources, _>(|_, _| {});
    }

    fn agents() -> [Value; 3] {
        [
            listed("coord", COORD, "idle"),
            listed("helper", HELPER, "offline"),
            listed("worker", WORKER, "offline"),
        ]
    }

    fn started(name: &str, already: bool) -> FakeReply {
        FakeReply::ok(json!({
            "ok": true, "session": name, "already_existed": already, "ready": "ready"
        }))
    }

    fn open(
        label: &str,
        setup: impl FnOnce(&FakeCore),
        cx: &mut gpui::TestAppContext,
    ) -> BoundViewHarness {
        let mut harness = BoundViewHarness::open(
            label,
            View::of(ViewKind::Team),
            |core| {
                let list = json!({ "items": agents(), "agents": agents() });
                core.route("GET", "/api/agents", FakeReply::ok(list));
                setup(core);
            },
            cx,
        );
        harness.wait_until(|pane, _| {
            matches!(pane.data, Some(Data::Team(_)))
                && pane.agents.registration_id("worker").is_some()
        });
        harness.draw();
        harness
    }

    /// [`open`], with no more reads of the roster than those the test takes in.
    fn open_still(
        label: &str,
        setup: impl FnOnce(&FakeCore),
        cx: &mut gpui::TestAppContext,
    ) -> BoundViewHarness {
        let harness = open(label, setup, cx);
        harness.read(|pane, _| pane.agents.stop_updates());
        harness
    }

    fn ask(harness: &mut BoundViewHarness, name: &str, action: TeamAgentAction) {
        harness.update(|pane, _, cx| pane.run_team_action(name.into(), None, action, cx));
    }

    fn answered(harness: &mut BoundViewHarness, name: &str) {
        harness.wait_until(|pane, _| !pane.team_actions_in_flight.contains(name));
        harness.draw();
    }

    fn read(harness: &mut BoundViewHarness, asked: Instant, agents: &[Value]) {
        harness.update(|pane, _, cx| take(pane, roster(asked, agents), cx));
    }

    #[track_caller]
    fn says(harness: &BoundViewHarness, expected: &[&str], when: &str) {
        assert_eq!(harness.read(|pane, _| lines(pane)), expected, "{when}");
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn each_agent_has_a_line_of_its_own(cx: &mut gpui::TestAppContext) {
        const FIRST: &str = "Its folder is gone.";
        const AGAIN: &str = "worker has no saved conversation.";
        let mut harness = open_still(
            "team-notice-each",
            |core| {
                let path = "/api/agents/worker/start";
                for reason in [FIRST, AGAIN] {
                    let refused = FakeReply::refused(409, "start_refused", reason);
                    core.enqueue("POST", path, refused);
                }
                let path = "/api/agents/helper/start";
                core.route("POST", path, started("helper", false));
            },
            cx,
        );
        ask(&mut harness, "worker", START);
        answered(&mut harness, "worker");
        ask(&mut harness, "helper", START);
        answered(&mut harness, "helper");
        let first = format!("worker: {FIRST}");
        says(&harness, &[&first, "Starting helper…"], "both");

        ask(&mut harness, "worker", START);
        answered(&mut harness, "worker");
        says(&harness, &[AGAIN, "Starting helper…"], "in its place");

        harness.click("team-notice-dismiss-worker");
        says(&harness, &["Starting helper…"], "its x");
        harness.finish();
    }

    #[gpui::test]
    fn only_a_read_that_began_after_the_answer_takes_a_starts_line_away(
        cx: &mut gpui::TestAppContext,
    ) {
        const REFUSED: &str = "worker does not fit the tmux that runs.";
        for (label, reply, answer) in [
            (
                "team-notice-refused",
                FakeReply::refused(409, "start_refused", REFUSED),
                REFUSED,
            ),
            (
                "team-notice-running",
                started("worker", true),
                "worker is already running.",
            ),
        ] {
            let path = "/api/agents/worker/start";
            let mut harness = open_still(label, |core| core.route("POST", path, reply), cx);
            let runs = [listed("worker", WORKER, "idle")];
            let before = Instant::now();
            ask(&mut harness, "worker", START);
            read(&mut harness, Instant::now(), &runs);
            says(&harness, &["Starting worker…"], "the request is out");

            answered(&mut harness, "worker");
            says(&harness, &[answer], "answered");
            read(&mut harness, before, &runs);
            says(&harness, &[answer], "asked before the answer");
            read(&mut harness, Instant::now(), &runs);
            says(&harness, &[], "asked after the answer");
            harness.finish();
        }
    }

    #[gpui::test]
    fn a_starts_line_stays_until_the_agent_is_known_to_run(cx: &mut gpui::TestAppContext) {
        const REFUSED: &str = "worker does not fit the tmux that runs.";
        let mut harness = open_still(
            "team-notice-unknown",
            |core| {
                let refused = FakeReply::refused(409, "start_refused", REFUSED);
                core.route("POST", "/api/agents/worker/start", refused);
            },
            cx,
        );
        ask(&mut harness, "worker", START);
        answered(&mut harness, "worker");
        let now = Instant::now();

        let mut stale = listed("worker", WORKER, "busy");
        stale["state_source"] = "stale".into();
        read(&mut harness, now, &[stale]);
        says(&harness, &[REFUSED], "stale");

        let mut silent = listed("worker", WORKER, "unknown");
        silent["machine"] = json!({ "id": "other-machine", "name": "laptop" });
        let mut silent = roster(now, &[silent]);
        let machines = json!({ "machines": [{
            "id": "other-machine", "name": "laptop", "home": false, "state": "offline"
        }] });
        silent.update_machines(Some(machines.to_string().as_bytes()));
        harness.update(|pane, _, cx| take(pane, silent, cx));
        let known = harness.read(|pane, _| pane.agents.known("worker"));
        assert!(known.online && !known.stale && known.silence.is_some());
        says(&harness, &[REFUSED], "silent");

        let mut failed = roster(now, &[listed("worker", WORKER, "idle")]);
        failed.unavailable();
        // Too old by now to be shown in place of the failure.
        failed.observed_at = None;
        harness.update(|pane, _, cx| take(pane, failed, cx));
        says(&harness, &[REFUSED], "failed");

        read(&mut harness, now, &[listed("worker", WORKER, "idle")]);
        says(&harness, &[], "it runs");
        harness.finish();
    }

    #[gpui::test]
    fn a_start_that_has_its_answer_asks_for_one_read(cx: &mut gpui::TestAppContext) {
        let runs = Arc::new(AtomicBool::new(false));
        let (start, listing) = (Arc::clone(&runs), runs);
        let mut harness = open(
            "team-notice-asks",
            move |core| {
                core.route_fn("POST", "/api/agents/worker/start", move |_| {
                    start.store(true, Ordering::Release);
                    started("worker", false)
                });
                core.route_fn("GET", "/api/agents", move |_| {
                    let runs = listing.load(Ordering::Acquire);
                    let state = if runs { "idle" } else { "offline" };
                    let list = [listed("worker", WORKER, state)];
                    FakeReply::ok(json!({ "items": list, "agents": list }))
                });
            },
            cx,
        );
        // With every window hidden while a read is out, the next one would come
        // 15 seconds after it, which is longer than this test waits.
        let machines = FakeReply::ok(json!({ "machines": [] }));
        let held = harness.core.enqueue_held("GET", ONCE_A_READ, machines);
        held.wait_arrived();
        harness.draw();
        let read = harness.read(|pane, _| pane.agents.observed_seq());
        let window = harness.window.window_id();
        harness
            .visual
            .update(|_, cx| agent_status::window_shown(window, Some(false), cx));
        held.release();
        harness.wait_until(|pane, _| pane.agents.observed_seq() > read);

        let since = harness.core.requests().len();
        ask(&mut harness, "worker", START);
        answered(&mut harness, "worker");
        harness.wait_until(|pane, _| lines(pane).is_empty());
        let requests = harness.core.requests().split_off(since);
        let reads = requests.iter().filter(|req| req.path == ONCE_A_READ);
        assert_eq!(reads.count(), 1);
        harness.finish();
    }

    #[gpui::test]
    fn what_a_stop_left_goes_only_with_the_agent(cx: &mut gpui::TestAppContext) {
        let mut harness = open_still(
            "team-notice-stop",
            |core| {
                let stopped = json!({ "ok": true, "session": "coord" });
                core.route("POST", "/api/agents/coord/stop", FakeReply::ok(stopped));
            },
            cx,
        );
        let runs = [listed("coord", COORD, "idle")];
        for (after, when) in [
            (vec![], "no longer listed"),
            (vec![listed("coord", HELPER, "offline")], "another agent"),
        ] {
            read(&mut harness, Instant::now(), &runs);
            ask(&mut harness, "coord", TeamAgentAction::Stop);
            answered(&mut harness, "coord");
            read(&mut harness, Instant::now(), &runs);
            says(&harness, &["Stopped coord."], "it runs again");
            read(&mut harness, Instant::now(), &after);
            says(&harness, &[], when);
        }
        harness.finish();
    }
}
