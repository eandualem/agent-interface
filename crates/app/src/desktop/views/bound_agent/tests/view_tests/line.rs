use super::*;

/// The card's line about a request that Core has yet to answer goes only when the
/// person closes it, and then for good.
#[gpui::test]
fn a_card_says_why_a_request_failed_unless_its_line_was_closed(cx: &mut gpui::TestAppContext) {
    const WHY: &str = "Its folder is gone.";
    const CLOSE: &str = "bound-agent-notice-dismiss";
    const REFRESH: &str = "bound-agent-refresh";
    let stop = format!("stop?expected_registration_id={REG}");
    let refused = || FakeReply::refused(409, "refused", WHY);
    let exited = || FakeReply::ok(json!({ "ok": false, "ready": "exited", "reason": WHY }));
    let mut wrong = Vec::new();
    for (asked, reply, pressed, said) in [
        ("start", exited(), REFRESH, true),
        ("start", exited(), CLOSE, false),
        ("restart", refused(), REFRESH, true),
        ("restart", refused(), CLOSE, false),
        (stop.as_str(), refused(), REFRESH, true),
        (stop.as_str(), refused(), CLOSE, false),
    ] {
        let mut agent = inspect_builder();
        let state = if asked == "start" { "offline" } else { "idle" };
        agent["state"] = json!(state);
        agent["online"] = json!(asked != "start");
        let mut harness = open_card("card-line", agent, state, cx);
        harness.read(|pane, _| pane.agents.stop_updates());
        let path = format!("/api/agents/builder/{asked}");
        let held = harness.core.enqueue_held("POST", &path, reply);
        match asked {
            "start" => harness.click("bound-agent-start"),
            "restart" => harness.click("bound-agent-restart"),
            _ => {
                harness.click("bound-agent-stop");
                harness.click("bound-agent-stop-confirm");
            }
        }
        held.wait_arrived();
        harness.click(pressed);
        held.release();
        harness.wait_until(|pane, cx| {
            let card = pane.bound_agent.as_ref().unwrap().read(cx);
            !card.in_flight.any()
        });
        harness.draw();
        let shown = harness.read(|pane, cx| {
            let card = pane.bound_agent.as_ref().unwrap().read(cx);
            let drawn = card.selection.borrow().texts();
            drawn.iter().any(|text| text.contains(WHY))
        });
        let closes = harness.visual.debug_bounds(CLOSE).is_some();
        if (shown, closes) != (said, said) {
            wrong.push(format!("{asked}, {pressed}: said {shown}, a line {closes}"));
        }
        harness.finish();
    }
    assert_eq!(wrong, Vec::<String>::new());
}
