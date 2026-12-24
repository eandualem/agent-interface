//! Quitting the app while a sign-in to Pro starts or waits.

use super::*;

fn cancels(dir: &Path) -> Vec<String> {
    let calls = calls(dir).into_iter();
    calls
        .filter(|call| call.starts_with("pro login cancel"))
        .collect()
}

/// The start's answer is there, and the interface has not taken it yet.
#[gpui::test]
fn a_login_that_starts_as_the_app_quits_is_cancelled_unopened(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let session = mount(dir.path(), PENDING, cx);
    session.update(cx, |s, cx| s.start(cx));
    let started = |dir: &Path| calls(dir).iter().any(|c| c.starts_with("pro login start"));
    while !started(dir.path()) {
        assert!(cx.executor().tick(), "the start is never asked for");
    }
    session.read_with(cx, |s, _| assert!(matches!(s.step, Step::Starting)));
    cx.quit();
    assert_eq!(cancels(dir.path()), ["pro login cancel --json login-1"]);
    assert_eq!(cx.opened_url(), None);
}

/// What Core was asked to cancel once the app quit with a login that waits,
/// its code being checked when `verifying`, and took its session down.
fn cancelled_waiting(verifying: bool, cx: &mut TestAppContext) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let session = mount(dir.path(), PENDING, cx);
    session.update(cx, |s, cx| s.start(cx));
    cx.run_until_parked();
    session.update(cx, |s, _| {
        let Step::Waiting(login) = &mut s.step else {
            panic!("the login does not wait");
        };
        login.verifying = verifying;
    });
    cx.quit();
    drop(session);
    cx.update(|_| {});
    cx.run_until_parked();
    cancels(dir.path())
}

#[gpui::test]
fn a_login_that_waits_as_the_app_quits_is_cancelled_once(cx: &mut TestAppContext) {
    assert_eq!(
        cancelled_waiting(false, cx),
        ["pro login cancel --json login-1"]
    );
}

#[gpui::test]
fn a_login_whose_code_is_checked_as_the_app_quits_is_left(cx: &mut TestAppContext) {
    assert!(cancelled_waiting(true, cx).is_empty());
}
