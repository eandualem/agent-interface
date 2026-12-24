//! Quitting the app with a sign-in that waits for the owner: nothing drives
//! the interface any more, and Core hears of it all the same, once.

use super::*;

/// The path of the sign-in `left`, which waits. Its cancel takes Core a
/// moment, and is recorded once Core has answered it.
fn left(harness: &BoundViewHarness) -> String {
    let left = path("/sign-ins/left");
    let waiting = sign_in("left", "waiting", "open_url", None);
    let core = &harness.core;
    core.route("POST", &path("/sign-ins"), FakeReply::ok(&waiting));
    core.route("GET", &left, FakeReply::ok(&waiting));
    core.route_fn("DELETE", &left, |_| {
        std::thread::sleep(Duration::from_millis(300));
        FakeReply::raw(204, "")
    });
    left
}

/// Let the app do what it asked for, up to Core's answer to `method path`,
/// which the interface has not taken yet.
fn answered(harness: &BoundViewHarness, method: &str, path: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while asked(harness, method, path) == 0 {
        assert!(std::time::Instant::now() < deadline, "{method} {path}");
        harness.visual.executor().tick();
    }
}

fn asked(harness: &BoundViewHarness, method: &str, path: &str) -> usize {
    let requests = harness.core.requests();
    let asked = requests
        .iter()
        .filter(|r| r.method == method && r.path == path);
    asked.count()
}

#[gpui::test]
fn a_start_answered_as_the_app_quits_is_cancelled(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let left = left(&harness);
    add(&mut harness, &accounts, Some("codex"));
    let login = dialog(&harness, &accounts);
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    answered(&harness, "POST", &path("/sign-ins"));
    harness.read(|_, cx| assert_eq!(login.read(cx).stage, super::super::Stage::Starting));
    harness.visual.quit();
    assert_eq!(asked(&harness, "DELETE", &left), 1);
}

#[gpui::test]
fn an_agents_start_answered_as_the_app_quits_is_cancelled(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let left = left(&harness);
    let agent = agent_account("guide", Some("a"), &["reviewer"]);
    let mut started = sign_in("left", "waiting", "none", None);
    started["account_id"] = "a".into();
    started["registration_id"] = "r1".into();
    started["other_agents"] = json!(["reviewer"]);
    let (account, start) = ("/api/agents/guide/account", "/api/agents/guide/sign-in");
    harness.core.route("GET", account, FakeReply::ok(agent));
    harness
        .core
        .route("POST", start, FakeReply::json(201, started));
    let login = sign_in_from_pane(&mut harness, &accounts, "guide");
    harness.wait_until(|_, cx| matches!(login.read(cx).stage, super::super::Stage::Shared(_)));
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| dialog.read_agent(cx)));
    answered(&harness, "POST", start);
    harness.visual.quit();
    assert_eq!(asked(&harness, "DELETE", &left), 1);
}

/// The dialog shows a waiting sign-in as the app quits, or as its last window
/// closes before that. Quitting ends once Core has the cancel.
fn waits_until_cancelled(closes_window: bool, cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let left = left(&harness);
    add(&mut harness, &accounts, Some("codex"));
    let login = dialog(&harness, &accounts);
    let action = serde_json::from_value(sign_in("left", "waiting", "none", None)).unwrap();
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| dialog.take(action, cx)));
    drop((login, accounts));
    if closes_window {
        harness.update(|_, window, _| window.remove_window());
    }
    harness.visual.quit();
    assert_eq!(asked(&harness, "DELETE", &left), 1);
}

#[gpui::test]
fn quitting_waits_until_a_waiting_sign_in_is_cancelled(cx: &mut gpui::TestAppContext) {
    waits_until_cancelled(false, cx);
}

#[gpui::test]
fn closing_the_last_window_waits_until_its_sign_in_is_cancelled(cx: &mut gpui::TestAppContext) {
    waits_until_cancelled(true, cx);
}

/// Close asked for the cancel: quitting sends no other.
#[gpui::test]
fn quitting_after_close_cancels_no_second_time(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let left = left(&harness);
    add(&mut harness, &accounts, Some("codex"));
    let login = dialog(&harness, &accounts);
    let action = serde_json::from_value(sign_in("left", "waiting", "none", None)).unwrap();
    harness.update(|_, _, cx| {
        login.update(cx, |dialog, cx| {
            dialog.take(action, cx);
            dialog.close(cx);
        })
    });
    answered(&harness, "DELETE", &left);
    harness.visual.quit();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(asked(&harness, "DELETE", &left), 1);
}

/// The app quits with a sign-in in `state`, `adopted` when it was picked up
/// from before: neither kind is ours to cancel.
fn goes_on_without_us(state: &str, adopted: bool, cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let left = left(&harness);
    add(&mut harness, &accounts, Some("codex"));
    let login = dialog(&harness, &accounts);
    let action = serde_json::from_value(sign_in("left", state, "none", None)).unwrap();
    harness.update(|_, _, cx| {
        login.update(cx, |dialog, cx| {
            dialog.take(action, cx);
            dialog.adopted = adopted;
        })
    });
    harness.visual.quit();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(asked(&harness, "DELETE", &left), 0);
}

#[gpui::test]
fn quitting_leaves_a_sign_in_whose_code_was_given(cx: &mut gpui::TestAppContext) {
    goes_on_without_us("signing_in", false, cx);
}

#[gpui::test]
fn quitting_leaves_a_sign_in_picked_up_from_before(cx: &mut gpui::TestAppContext) {
    goes_on_without_us("waiting", true, cx);
}
