//! New profile's sign-in asks which of the account's plans to use.

use super::*;
use crate::desktop::tests::{BrowserHarness, FakeCore, FakeReply};
use serde_json::{Value, json};

fn path(rest: &str) -> String {
    format!("/api/runtime-accounts/sign-ins{rest}?machine=5f2c9e0d1b7a4e38")
}

fn listed(names: impl IntoIterator<Item = String>) -> Value {
    let plans = (1..).zip(names);
    plans
        .map(|(number, label)| json!({"number": number, "label": label}))
        .collect()
}

/// As many plans as Core passes on, with names as long.
pub(in crate::desktop) fn fifty_long() -> Value {
    listed((1..=50).map(|n| {
        let name = format!("Plan {n} {}", "of a long name ".repeat(13));
        name.chars().take(200).collect()
    }))
}

/// Three plans with names of ordinary length, which take two lines.
pub(in crate::desktop) fn three() -> Value {
    listed(
        [
            "Business Plan (Project: proj-one, Location: global)",
            "Enterprise Plan (Project: proj-two, Location: us)",
            "Standard Plan (Project: proj-three, Location: eu)",
        ]
        .map(str::to_owned),
    )
}

/// What makes New profile's guide on `profile`. It keeps its files in `root`.
pub(super) fn guide(
    root: PathBuf,
    (profile, connection, client): (Profile, Connection, Client),
) -> impl FnOnce(&mut Window, &mut Context<Flow>) -> Flow {
    move |window: &mut Window, cx: &mut Context<Flow>| {
        let (directory, git) = (Some(root.clone()), (String::new(), String::new()));
        let mut flow = Flow::for_test(client, directory, String::new(), None, git, window, cx);
        flow.screen = Screen::Guide;
        flow.connection = Some(connection);
        flow.show_guide(root, profile, window, cx);
        flow
    }
}

/// A Core whose sign-in asks for one of `plans`, and what makes New profile's
/// guide on it, whose tool has no account yet. The guide keeps its files in
/// `dir`.
pub(in crate::desktop) fn asking(
    label: &str,
    plans: Value,
    dir: &std::path::Path,
) -> (
    FakeCore,
    impl FnOnce(&mut Window, &mut Context<Flow>) -> Flow + use<>,
) {
    let root = dir.canonicalize().unwrap();
    let (server, profile, connection, client) =
        choices::tests::profile_without_accounts(label, &root, false);
    let question = json!({
        "id": "s1", "runtime": "codex", "machine": "5f2c9e0d1b7a4e38", "account_id": null,
        "state": "waiting", "next_action": "choose_plan", "plans": plans, "url": null,
        "user_code": null, "expires_at": "2099-01-01T00:00:00Z", "error": null
    });
    server.route("POST", &path(""), FakeReply::ok(&question));
    server.route("GET", &path("/s1"), FakeReply::ok(&question));
    (server, guide(root, (profile, connection, client)))
}

/// New profile with the question, in a window as it first opens.
fn asked(
    label: &str,
    plans: Value,
    dir: &std::path::Path,
    cx: &mut gpui::TestAppContext,
) -> (FakeCore, BrowserHarness, gpui::VisualTestContext) {
    let (server, made) = asking(label, plans, dir);
    let beside = format!("{label}-beside");
    let (harness, mut vcx, _flow) = beside_a_workspace(&beside, false, made, cx);
    let t = tokens();
    vcx.simulate_resize(gpui::size(
        px(t.size.window_width),
        px(t.size.window_height),
    ));
    settle(&mut vcx);
    vcx.simulate_keystrokes("enter");
    settle(&mut vcx);
    (server, harness, vcx)
}

/// The plan `row` stands whole in the list.
fn stands_whole(row: &'static str, cx: &mut gpui::VisualTestContext) {
    let list = cx.debug_bounds("sign-in-plans").expect("the plans");
    let at = cx.debug_bounds(row).expect(row);
    assert!(
        at.top() >= list.top() && at.bottom() <= list.bottom(),
        "{row} at {at:?} in {list:?}"
    );
}

#[gpui::test]
fn three_plans_of_two_lines_stand_whole_in_new_profile(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_server, harness, mut vcx) = asked("flow-three", three(), dir.path(), cx);
    for row in ["sign-in-plan-1", "sign-in-plan-2", "sign-in-plan-3"] {
        stands_whole(row, &mut vcx);
    }
    harness.close(&mut vcx);
}

#[gpui::test]
fn fifty_long_plans_leave_continue_and_cancel_in_reach_in_new_profile(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (server, harness, mut vcx) = asked("flow-plans", fifty_long(), dir.path(), cx);
    let refused = FakeReply::refused(422, "invalid_request", "No such number.");
    server.route("POST", &path("/s1/plan"), refused);
    let cx = &mut vcx;

    // Up chooses the last one, which is scrolled into sight.
    let since = server.request_cursor();
    let choose_last = |cx: &mut gpui::VisualTestContext| {
        cx.simulate_keystrokes("up");
        settle(cx);
        stands_whole("sign-in-plan-50", cx);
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
