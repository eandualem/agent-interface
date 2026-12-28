use super::*;
use crate::desktop::{
    Browser,
    quick::Quick,
    scenarios::{self, TwoProfileBrowser},
};

#[gpui::test]
fn a_stop_and_its_refusal_stay_with_their_profile(cx: &mut gpui::TestAppContext) {
    const REFUSED: &str = "coord could not be stopped.";
    let path = format!("/api/agents/coord/stop?expected_registration_id={COORD}");
    let team = |core: &FakeCore| {
        let list = json!({ "items": agents(), "agents": agents() });
        core.route("GET", "/api/agents", FakeReply::ok(list));
    };
    let mut two = TwoProfileBrowser::start_without_tmux("team-a", "team-b", team, team, cx);
    two.core_a.route(
        "POST",
        &path,
        FakeReply::refused(409, "stop_refused", REFUSED),
    );
    let a = &two.workspace_a;
    let b = &two.workspace_b;
    // Open Team on each visit. Do the first round trip in one update,
    // so the answer to the POST cannot race the second Stop.
    let visit =
        |browser: &mut Browser, id: &str, window: &mut gpui::Window, cx: &mut Context<Browser>| {
            browser
                .layout
                .as_mut()
                .unwrap()
                .navigate_mut(|m| m.choose_workspace(id));
            browser.open_quick(Quick::Team, window, cx);
            browser.quick.shown().expect("Team")
        };
    let stop = |pane: &mut ViewPane, cx: &mut Context<ViewPane>| {
        pane.run_team_action(
            "coord".into(),
            Some(COORD.into()),
            TeamAgentAction::Stop,
            cx,
        );
    };
    two.window
        .update(&mut two.vcx, |browser, window, cx| {
            visit(browser, a, window, cx).update(cx, stop);
            let other = visit(browser, b, window, cx);
            assert!(lines(other.read(cx)).is_empty());
            assert!(other.read(cx).team_actions_in_flight.is_empty());
            let back = visit(browser, a, window, cx);
            assert!(back.read(cx).team_actions_in_flight.contains("coord"));
            assert_eq!(lines(back.read(cx)), ["Stopping coord…"]);
            back.update(cx, stop);
        })
        .unwrap();
    scenarios::wait_until(&mut two.vcx, two.window, |browser, cx| {
        let team = browser.quick.shown().expect("Team");
        team.read(cx).team_actions_in_flight.is_empty()
    });
    let requests = two.core_a.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.method == "POST" && r.path == path)
            .count(),
        1
    );
    two.window
        .update(&mut two.vcx, |browser, window, cx| {
            let other = visit(browser, b, window, cx);
            assert!(lines(other.read(cx)).is_empty());
            let back = visit(browser, a, window, cx);
            assert_eq!(lines(back.read(cx)), [REFUSED]);
            back.update(cx, |pane, _| pane.team_notices.dismiss(COORD));
            visit(browser, b, window, cx);
            assert_eq!(browser.quick.parked_count(), 0);
        })
        .unwrap();
    two.close();
}
