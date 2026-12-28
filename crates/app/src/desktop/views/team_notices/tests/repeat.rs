use super::*;

#[gpui::test]
fn a_second_restart_cannot_hide_the_first_jobs_failure(cx: &mut gpui::TestAppContext) {
    const PATH: &str = "/api/agents/builder/restart";
    const HISTORY: &str = "/api/agents/builder/restarts?limit=10&cursor=start";
    const CONFLICT: &str = "'builder' already has a pending restart (#12); let it finish, or start the agent by hand to carry it out now";
    const WHY: &str = "Its machine runs an older version.";
    let mut list = agents();
    list[0] = listed("builder", COORD, "idle");
    let mut harness = open_still(
        "team-restart-twice",
        |core| {
            let agents = json!({ "items": list, "agents": list });
            core.route("GET", "/api/agents", FakeReply::ok(agents));
            let taken = FakeReply::json(202, json!({ "id": 12, "status": "pending" }));
            core.enqueue("POST", PATH, taken);
            core.enqueue("POST", PATH, FakeReply::refused(409, "conflict", CONFLICT));
            let failed = json!({ "id": 12, "status": "failed", "result": { "reason": WHY } });
            let history = json!({ "items": [failed], "next_cursor": null });
            core.route("GET", HISTORY, FakeReply::ok(history));
        },
        cx,
    );

    let since = harness.core.requests().len();
    harness.click("team--builder-more");
    harness.click("team--builder-restart");
    answered(&mut harness, "builder");
    says(&harness, &["Restarting builder…"], "accepted");

    let mut pending = list.clone();
    pending[0]["restart"] = json!({ "id": 12, "phase": "stopping", "status": "pending" });
    read_on(&mut harness, &pending);
    harness.draw();
    harness.click("team--builder-more");
    let offered = ["team--builder-restart", "team--builder-restart-resume"]
        .map(|entry| harness.visual.debug_bounds(entry).is_some());
    assert!(harness.visual.debug_bounds("team--builder-stop").is_some());

    // Even an action from a menu drawn earlier must leave the numbered line alone.
    ask(
        &mut harness,
        "builder",
        TeamAgentAction::Restart { resume: true },
    );
    answered(&mut harness, "builder");
    // Once the roster no longer lists it, its history is still on the way.
    read(&mut harness, Instant::now(), &list);
    ask(&mut harness, "builder", RESTART);
    harness.visual.run_until_parked();
    let shown = harness.read(|pane, _| lines(pane));
    assert_eq!(
        (harness.posts(since), shown, offered),
        (1, vec![format!("builder: {WHY}")], [false, false]),
    );
    harness.finish();
}
