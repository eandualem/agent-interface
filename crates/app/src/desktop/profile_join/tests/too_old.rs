//! A Core older than `MINIMUM_CORE`: it stops before sending a join, so
//! nothing is asked for again, or given up, until the person says so.

use super::*;
use crate::desktop::profile_picker;

fn set_version(dir: &std::path::Path, line: &str) {
    std::fs::write(dir.join("version"), line).unwrap();
}

/// A retryable `service_unavailable` reply that keeps the pane in `Stage::Joining`.
fn service_unavailable_reply() -> (i32, serde_json::Value) {
    (
        3,
        json!({
            "schema_version": 4, "request_id": "__REQ_ID__", "seq": 2, "type": "result",
            "action": "join_profile", "status": "action_required", "code": "service_unavailable",
            "message": "Start the service first.", "data": {}, "completed_steps": [],
            "retry": "same_request",
        }),
    )
}

fn cancelled_reply() -> (i32, serde_json::Value) {
    (
        0,
        json!({
            "schema_version": 4, "request_id": "__REQ_ID__", "seq": 2, "type": "result",
            "action": "cancel_join_profile", "status": "completed", "code": "join_cancelled",
            "message": "cancelled",
            "data": { "cancelled_request_id": "__REQ_ID__", "can_start_new_request": true },
            "completed_steps": [], "retry": "new_request",
        }),
    )
}

/// The login shell's refreshed PATH read on Try again.
const NEW_PATH: &str = "/opt/homebrew/bin:/usr/bin:/bin";

fn page(client: Client, cx: &mut Context<Pane>) -> Pane {
    let mut page = Pane::new(client, cx);
    page.login_path = || NEW_PATH.into();
    page
}

fn press(button: &'static str, cx: &mut gpui::VisualTestContext) {
    let at = cx.debug_bounds(button).expect(button).center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.refresh().unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn it_is_said_and_only_try_again_sends_the_join_once_upgraded(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    set_version(dir.path(), "agent-interface 0.5.8\n");
    let replies = [approval_required_reply()];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
    join_by_code(&pane, cx);
    pane.read_with(cx, |view, _| {
        assert_eq!(
            view.words().unwrap().1.as_ref(),
            profile_picker::core_too_old("0.5.8")
        );
        assert!(view.note.is_none());
        assert!(!view.following.load(Ordering::Acquire));
    });
    assert!(
        cx.debug_bounds("join-reason-copy").is_some(),
        "nothing copies it"
    );
    press("join-reason-copy", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(profile_picker::core_too_old("0.5.8")));
    assert!(
        read_captured(&capture).is_empty(),
        "an older Core is never sent setup"
    );
    cx.executor().advance_clock(ASK_AGAIN);
    cx.run_until_parked();
    assert!(
        read_captured(&capture).is_empty(),
        "it asks no more by itself"
    );

    set_version(dir.path(), "agent-interface 0.5.9\n");
    press("join-retry", cx);
    pane.read_with(cx, |view, _| {
        assert!(matches!(view.stage, Stage::Waiting(_)));
        assert!(view.following.load(Ordering::Acquire));
    });
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["action"], "join_profile");
}

/// Try again refreshes the login shell's PATH before re-checking Core.
#[gpui::test]
fn try_again_looks_for_programs_where_a_new_terminal_does(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    set_version(dir.path(), "agent-interface 0.5.8\n");
    let replies = [approval_required_reply()];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
    join_by_code(&pane, cx);
    assert!(read_captured(&capture).is_empty());

    set_version(dir.path(), "agent-interface 0.5.9\n");
    pane.update(cx, |view, cx| {
        view.try_again(cx);
        assert!(view.busy, "it works");
        // A second press.
        view.try_again(cx);
    });
    cx.run_until_parked();
    let paths = std::fs::read_to_string(dir.path().join("paths")).unwrap();
    assert_eq!(paths.lines().next(), Some(NEW_PATH));
    assert_eq!(read_captured(&capture).len(), 1);
    pane.read_with(cx, |view, _| assert_eq!(view.client.path_env(), NEW_PATH));
}

#[gpui::test]
fn back_and_cancel_while_it_looks_send_nothing(cx: &mut gpui::TestAppContext) {
    for leave in [Pane::back, Pane::cancel] {
        let dir = tempfile::tempdir().unwrap();
        set_version(dir.path(), "agent-interface 0.5.8\n");
        let (client, capture) = fake_setup_cli(dir.path(), &[]);
        let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
        join_by_code(&pane, cx);
        pane.update(cx, |view, cx| {
            view.try_again(cx);
            leave(view, cx);
        });
        cx.run_until_parked();
        assert!(read_captured(&capture).is_empty());
        pane.read_with(cx, |view, _| {
            assert!(!view.join_live() && view.retry.is_none())
        });
    }
}

/// Pressed once Core has answered, and before.
#[gpui::test]
fn back_and_cancel_leave_at_once_and_send_nothing(cx: &mut gpui::TestAppContext) {
    for (back, before) in [(true, false), (false, false), (true, true), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        set_version(dir.path(), "agent-interface 0.5.8\n");
        let (client, capture) = fake_setup_cli(dir.path(), &[]);
        let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
        let left = std::rc::Rc::new(std::cell::Cell::new(false));
        let leaves = left.clone();
        let _sub = cx.update(|_, cx| cx.subscribe(&pane, move |_, _: &Back, _| leaves.set(true)));
        let leave = if back { Pane::back } else { Pane::cancel };
        if before {
            join_by_code_and(&pane, leave, cx);
        } else {
            join_by_code(&pane, cx);
            pane.update(cx, leave);
            cx.run_until_parked();
        }
        let case = format!("back: {back}, before the answer: {before}");
        assert!(read_captured(&capture).is_empty(), "{case}");
        assert_eq!(left.get(), back, "{case}");
        pane.read_with(cx, |view, _| {
            // A page that closes gives up only a join in progress.
            assert!(!view.join_live(), "{case}");
            assert!(back || matches!(view.stage, Stage::Asking), "{case}");
        });
    }
}

/// The version turns out fine, but the join was given up by then.
#[gpui::test]
fn back_and_cancel_while_the_version_is_read_send_no_join(cx: &mut gpui::TestAppContext) {
    for leave in [Pane::back, Pane::cancel] {
        let dir = tempfile::tempdir().unwrap();
        let (client, capture) = fake_setup_cli(dir.path(), &[joined_reply()]);
        let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
        join_by_code_and(&pane, leave, cx);
        assert!(read_captured(&capture).is_empty());
        pane.read_with(cx, |view, _| assert!(!view.join_live() && !view.busy));
    }
}

#[gpui::test]
fn an_unreadable_version_proceeds_with_the_join(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    set_version(dir.path(), "agent-interface unknown\n");
    let (client, capture) = fake_setup_cli(dir.path(), &[approval_required_reply()]);
    let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
    join_by_code(&pane, cx);
    pane.read_with(cx, |view, _| {
        assert!(matches!(view.stage, Stage::Waiting(_)));
    });
    assert_eq!(read_captured(&capture).len(), 1);
}

/// A guard: cancelling goes through even with an older Core, both while
/// `Stage::Joining` and while `Stage::Waiting` (and following in Waiting stays
/// unblocked).
#[gpui::test]
fn cancel_goes_through_with_older_core_while_joining_and_waiting(cx: &mut gpui::TestAppContext) {
    // 1. While Stage::Waiting.
    let dir = tempfile::tempdir().unwrap();
    let replies = [
        approval_required_reply(),
        approval_required_reply(),
        cancelled_reply(),
    ];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
    join_by_code(&pane, cx);
    set_version(dir.path(), "agent-interface 0.5.8\n");
    pane.update(cx, Pane::ask);
    cx.run_until_parked();
    pane.read_with(cx, |view, _| {
        assert!(matches!(view.stage, Stage::Waiting(_)));
    });
    pane.update(cx, Pane::cancel);
    cx.run_until_parked();
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2]["action"], "cancel_join_profile");
    assert_eq!(sent[2]["request_id"], sent[0]["request_id"]);

    // 2. While Stage::Joining.
    let dir = tempfile::tempdir().unwrap();
    let replies = [service_unavailable_reply(), cancelled_reply()];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
    join_by_code(&pane, cx);
    pane.read_with(cx, |view, _| {
        assert!(matches!(view.stage, Stage::Joining { .. }));
    });
    set_version(dir.path(), "agent-interface 0.5.8\n");
    pane.update(cx, Pane::cancel);
    cx.run_until_parked();
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["action"], "cancel_join_profile");
    assert_eq!(sent[1]["request_id"], sent[0]["request_id"]);
}

/// Its answer was lost, and Core is another one by the time it is asked again.
#[gpui::test]
fn a_join_that_was_sent_is_followed_whatever_core_is_there_now(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let replies = [service_unavailable_reply(), approval_required_reply()];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
    join_by_code(&pane, cx);
    set_version(dir.path(), "agent-interface 0.5.8\n");
    pane.update(cx, Pane::ask);
    cx.run_until_parked();
    pane.read_with(cx, |view, _| {
        assert!(view.join_live(), "it can still be cancelled");
        assert!(matches!(view.stage, Stage::Waiting(_)));
    });
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["request_id"], sent[0]["request_id"]);
}

#[gpui::test]
fn closing_while_the_version_is_read_sends_nothing(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (client, capture) = fake_setup_cli(dir.path(), &[cancelled_reply()]);
    let (pane, vcx) = cx.add_window_view(|_, cx| page(client, cx));
    join_by_code_and(&pane, |view, _| view.give_up_in_background(), vcx);
    // Quitting waits for a cancellation under way.
    cx.quit();
    assert!(read_captured(&capture).is_empty());
}
