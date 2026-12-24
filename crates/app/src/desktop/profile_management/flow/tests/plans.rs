//! New profile's sign-in asks which of the account's plans to use.

use super::*;
use crate::desktop::tests::{FakeCore, FakeReply};
use serde_json::{Value, json};

fn path(rest: &str) -> String {
    format!("/api/runtime-accounts/sign-ins{rest}?machine=5f2c9e0d1b7a4e38")
}

/// A Core whose sign-in asks for one of as many plans, and as long, as Core
/// passes on, and what makes New profile's guide on it, whose tool has no
/// account yet. The guide keeps its files in `dir`.
pub(in crate::desktop) fn asking(
    label: &str,
    dir: &std::path::Path,
) -> (
    FakeCore,
    impl FnOnce(&mut Window, &mut Context<Flow>) -> Flow,
) {
    let root = dir.canonicalize().unwrap();
    let (server, profile, connection, client) =
        choices::tests::profile_without_accounts(label, &root, false);
    let plans: Value = (1..=50)
        .map(|n| {
            let label = format!("Plan {n} {}", "of a long name ".repeat(13));
            json!({"number": n, "label": label.chars().take(200).collect::<String>()})
        })
        .collect();
    let question = json!({
        "id": "s1", "runtime": "codex", "machine": "5f2c9e0d1b7a4e38", "account_id": null,
        "state": "waiting", "next_action": "choose_plan", "plans": plans, "url": null,
        "user_code": null, "expires_at": "2099-01-01T00:00:00Z", "error": null
    });
    server.route("POST", &path(""), FakeReply::ok(&question));
    server.route("GET", &path("/s1"), FakeReply::ok(&question));
    let made = move |window: &mut Window, cx: &mut Context<Flow>| {
        let (directory, git) = (Some(root.clone()), (String::new(), String::new()));
        let mut flow = Flow::for_test(client, directory, String::new(), None, git, window, cx);
        flow.screen = Screen::Guide;
        flow.connection = Some(connection);
        flow.show_guide(root, profile, window, cx);
        flow
    };
    (server, made)
}

/// In a window as it first opens.
#[gpui::test]
fn fifty_long_plans_leave_continue_and_cancel_in_reach_in_new_profile(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (server, made) = asking("flow-plans", dir.path());
    let refused = FakeReply::refused(422, "invalid_request", "No such number.");
    server.route("POST", &path("/s1/plan"), refused);
    let (harness, mut vcx, _flow) = beside_a_workspace("flow-plans-beside", false, made, cx);
    let cx = &mut vcx;
    let t = tokens();
    cx.simulate_resize(gpui::size(
        px(t.size.window_width),
        px(t.size.window_height),
    ));
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);

    // Up chooses the last one, which is scrolled into sight from its start,
    // since it is taller than the list.
    let since = server.request_cursor();
    let choose_last = |cx: &mut gpui::VisualTestContext| {
        cx.simulate_keystrokes("up");
        settle(cx);
        let list = cx.debug_bounds("sign-in-plans").expect("the plans");
        let last = cx.debug_bounds("sign-in-plan-50").expect("the last");
        let off = (last.top() - list.top()).abs();
        assert!(off < px(1.0), "{last:?} in {list:?}");
    };
    let chosen = || {
        let sent = server.requests().split_off(since);
        let sent = sent.iter().filter(|r| r.method == "POST");
        sent.map(|r| (r.path.clone(), r.json())).collect::<Vec<_>>()
    };
    let last = (path("/s1/plan"), json!({"number": 50}));
    choose_last(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(chosen(), std::slice::from_ref(&last));

    // Core refuses it. What the dialog says of that, Continue and Cancel stand
    // above the status row, and both take a press where they stand.
    let foot = cx.debug_bounds("status-row").expect("the row").top();
    for shown in [
        "sign-in-plan-continue",
        "sign-in-cancel-running",
        "sign-in-note",
    ] {
        let at = cx.debug_bounds(shown).expect(shown);
        assert!(at.bottom() <= foot, "{shown} at {at:?} over {foot:?}");
    }
    choose_last(cx);
    let at = cx.debug_bounds("sign-in-plan-continue").unwrap();
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    settle(cx);
    assert_eq!(chosen(), [last.clone(), last]);
    let at = cx.debug_bounds("sign-in-cancel-running").unwrap();
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    settle(cx);
    server.wait_for_request(since, "DELETE", &path("/s1"));
    harness.close(&mut vcx);
}
