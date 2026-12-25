//! A Core too old to look for the app's own tmux: it stops before it begins the
//! join, so nothing is asked for again, or given up, until the person says so.

use super::*;
use crate::desktop::own_tmux::{CORE_TOO_OLD, NO_TMUX};

/// Core 0.5.5 finds no tmux.
fn no_tmux() -> (i32, serde_json::Value) {
    let reply = json!({
        "schema_version": 4, "request_id": "__REQ_ID__", "seq": 2, "type": "result",
        "action": "join_profile", "status": "action_required", "code": "runtime_missing",
        "message": NO_TMUX, "data": {}, "completed_steps": [], "retry": "same_request",
    });
    (3, reply)
}

/// The PATH once Homebrew is there, whose folder the page's first one lacks.
const NEW_PATH: &str = "/opt/homebrew/bin:/usr/bin:/bin";

/// The page where terminals use the app's tmux.
fn page(client: Client, cx: &mut Context<Pane>) -> Pane {
    let mut page = Pane::new(client, cx);
    page.tmux = agent_interface_tmux::own::place;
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
fn it_is_said_and_only_try_again_sends_the_same_join_again(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let replies = [no_tmux(), approval_required_reply()];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
    join_by_code(&pane, cx);
    pane.read_with(cx, |view, _| {
        assert_eq!(view.words().unwrap().1.as_ref(), CORE_TOO_OLD);
        assert!(view.note.is_none());
        assert!(!view.following.load(Ordering::Acquire));
    });
    cx.executor().advance_clock(ASK_AGAIN);
    cx.run_until_parked();
    assert_eq!(
        read_captured(&capture).len(),
        1,
        "it asks no more by itself"
    );

    press("join-retry", cx);
    pane.read_with(cx, |view, _| {
        assert!(matches!(view.stage, Stage::Waiting(_)));
        assert!(view.following.load(Ordering::Acquire));
    });
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1], "the same ID, code and folder");
}

/// Homebrew's folder may be there only since the page said to install it.
#[gpui::test]
fn try_again_looks_for_programs_where_a_new_terminal_does(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let replies = [no_tmux(), approval_required_reply()];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
    join_by_code(&pane, cx);
    pane.update(cx, |view, cx| {
        view.try_again(cx);
        assert!(view.busy, "it works");
        // A second press.
        view.try_again(cx);
    });
    cx.run_until_parked();
    let paths = std::fs::read_to_string(dir.path().join("paths")).unwrap();
    assert_eq!(paths.lines().nth(1), Some(NEW_PATH));
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1], "the same request");
    pane.read_with(cx, |view, _| assert_eq!(view.client.path_env(), NEW_PATH));
}

#[gpui::test]
fn back_and_cancel_while_it_looks_send_nothing(cx: &mut gpui::TestAppContext) {
    for leave in [Pane::back, Pane::cancel] {
        let dir = tempfile::tempdir().unwrap();
        let (client, capture) = fake_setup_cli(dir.path(), &[no_tmux()]);
        let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
        join_by_code(&pane, cx);
        pane.update(cx, |view, cx| {
            view.try_again(cx);
            leave(view, cx);
        });
        cx.run_until_parked();
        assert_eq!(read_captured(&capture).len(), 1);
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
        let (client, capture) = fake_setup_cli(dir.path(), &[no_tmux()]);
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
        assert_eq!(read_captured(&capture).len(), 1, "{case}");
        assert_eq!(left.get(), back, "{case}");
        pane.read_with(cx, |view, _| {
            // A page that closes gives up only a join in progress.
            assert!(!view.join_live(), "{case}");
            assert!(back || matches!(view.stage, Stage::Asking), "{case}");
        });
    }
}

/// A guard: a join that waits for approval was begun, whatever Core says later.
#[gpui::test]
fn a_join_that_waits_for_approval_is_still_cancelled(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let replies = [approval_required_reply(), no_tmux()];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| page(client, cx));
    join_by_code(&pane, cx);
    pane.update(cx, Pane::ask);
    cx.run_until_parked();
    pane.read_with(cx, |view, _| {
        assert!(matches!(view.stage, Stage::Waiting(_)));
        assert_eq!(view.note.as_deref(), Some(NO_TMUX));
    });
    pane.update(cx, Pane::cancel);
    cx.run_until_parked();
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2]["action"], "cancel_join_profile");
    assert_eq!(sent[2]["request_id"], sent[0]["request_id"]);
}
