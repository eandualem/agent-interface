use super::super::words;
use crate::desktop::{tests::FakeReply, views::test_core::BoundViewHarness};
use agent_interface_model::{View, ViewKind};
use agent_interface_roster::profiles::runtime_accounts::SignInState;
use gpui::{ClipboardItem, Entity};
use serde_json::{Value, json};
use std::time::Duration;

const MACHINE: &str = "machine-usage-sign-in";

fn path(rest: &str) -> String {
    format!("/api/runtime-accounts{rest}?machine={MACHINE}")
}

fn sign_in(id: &str, state: &str, next_action: &str, url: Option<&str>) -> Value {
    json!({
        "id": id,
        "runtime": "codex",
        "machine": MACHINE,
        "account_id": null,
        "state": state,
        "next_action": next_action,
        "url": url,
        "user_code": null,
        "expires_at": "2026-12-14T09:10:00Z",
        "error": null
    })
}

fn open(cx: &mut gpui::TestAppContext) -> (BoundViewHarness, Entity<super::super::Pane>) {
    let mut snapshot: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/runtime_accounts/fixtures/runtime-accounts.json"
    ))
    .unwrap();
    snapshot["machine"] = MACHINE.into();
    let mut harness = BoundViewHarness::open(
        "usage-sign-in",
        View::of(ViewKind::Usage),
        |core| core.route("GET", &path(""), FakeReply::ok(snapshot)),
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).snapshot.is_some())
    });
    harness.draw();
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    (harness, accounts)
}

fn add(
    harness: &mut BoundViewHarness,
    accounts: &Entity<super::super::Pane>,
    runtime: Option<&str>,
) {
    let runtime = runtime.map(str::to_owned);
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| pane.add_account(runtime, window, cx))
    });
}

fn dialog(
    harness: &BoundViewHarness,
    accounts: &Entity<super::super::Pane>,
) -> Entity<super::Dialog> {
    harness.read(|_, cx| accounts.read(cx).sign_in.as_ref().unwrap().0.clone())
}

/// One beat of the dialog's poll.
fn beat(harness: &mut BoundViewHarness) {
    harness
        .visual
        .executor()
        .advance_clock(Duration::from_secs(1));
    harness.visual.run_until_parked();
}

#[gpui::test]
fn a_code_brought_back_is_sent_only_once_confirmed_and_signs_in(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = open(cx);
    let waiting = sign_in(
        "s1",
        "waiting",
        "paste_into_app",
        Some("https://example.org/login"),
    );
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(&waiting));
    harness
        .core
        .route("GET", &path("/sign-ins/s1"), FakeReply::ok(&waiting));
    let mut signed_in = sign_in("s1", "signed_in", "none", None);
    signed_in["account_id"] = "b".into();
    harness
        .core
        .route("POST", &path("/sign-ins/s1/code"), FakeReply::ok(signed_in));

    // The name suggested is one none of Codex's accounts has.
    add(&mut harness, &accounts, None);
    let dialog = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        window.activate_window();
        dialog.update(cx, |dialog, cx| {
            assert_eq!(dialog.runtime.as_deref(), Some("codex"));
            assert_eq!(dialog.label.read(cx).value(), "Codex");
            dialog.continue_in_browser(cx);
        })
    });
    let started = harness.drive_until_request(0, "POST", &path("/sign-ins"));
    assert_eq!(
        started.json(),
        json!({"runtime": "codex", "label": "Codex"})
    );
    harness.wait_until(|_, cx| dialog.read(cx).action().is_some());
    assert_eq!(
        harness.visual.opened_url().as_deref(),
        Some("https://example.org/login")
    );

    // What the clipboard held before the step showed is never taken.
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string("old".into()));
    beat(&mut harness);
    harness.wait_until(|_, cx| dialog.read(cx).clipboard.is_some());
    assert_eq!(harness.read(|_, cx| dialog.read(cx).picked.clone()), None);
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string(" ABC-123 \n".into()));
    beat(&mut harness);
    harness.wait_until(|_, cx| dialog.read(cx).picked.as_deref() == Some("ABC-123"));
    let since = harness.core.requests().len();
    assert!(
        !harness.core.requests()[..since]
            .iter()
            .any(|request| request.path.ends_with("/code"))
    );

    harness
        .update(|_, _, cx| dialog.update(cx, |dialog, cx| dialog.send_code("ABC-123".into(), cx)));
    let sent = harness.drive_until_request(since, "POST", &path("/sign-ins/s1/code"));
    assert_eq!(sent.json(), json!({"code": "ABC-123"}));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    assert_eq!(
        harness
            .read(|_, cx| accounts.read(cx).selected.clone())
            .as_deref(),
        Some("b")
    );
    harness.finish();
}

#[gpui::test]
fn a_failed_sign_in_says_cores_words_and_one_under_way_is_cancelled_on_close(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, accounts) = open(cx);
    let mut failed = sign_in("s2", "failed", "none", None);
    failed["error"] = json!({
        "code": "callback_unavailable",
        "message": "This provider can't finish signing in here."
    });
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(failed));
    add(&mut harness, &accounts, Some("codex"));
    let first = dialog(&harness, &accounts);
    harness.update(|_, _, cx| first.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    harness.wait_until(|_, cx| {
        first
            .read(cx)
            .action()
            .is_some_and(|action| action.state == SignInState::Failed)
    });
    let action = harness.read(|_, cx| first.read(cx).action().cloned().unwrap());
    assert_eq!(
        words::sign_in_body(&action, "Codex"),
        "This provider can't finish signing in here."
    );
    // An ended sign-in closes with nothing to cancel.
    harness.update(|_, _, cx| first.update(cx, |dialog, cx| dialog.close(cx)));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());

    // A code to enter on the site is shown, never looked for on the
    // clipboard; closing cancels the sign-in under way.
    let mut device = sign_in(
        "s3",
        "waiting",
        "enter_on_site",
        Some("https://example.org/device"),
    );
    device["user_code"] = "WXYZ-1234".into();
    harness
        .core
        .route("POST", &path("/sign-ins"), FakeReply::ok(&device));
    harness
        .core
        .route("GET", &path("/sign-ins/s3"), FakeReply::ok(&device));
    harness
        .core
        .route("DELETE", &path("/sign-ins/s3"), FakeReply::raw(204, ""));
    add(&mut harness, &accounts, Some("codex"));
    let second = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        window.activate_window();
        second.update(cx, |dialog, cx| dialog.continue_in_browser(cx))
    });
    harness.wait_until(|_, cx| second.read(cx).action().is_some());
    assert_eq!(
        harness.visual.opened_url().as_deref(),
        Some("https://example.org/device")
    );
    harness.draw();
    beat(&mut harness);
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string("ABC-123".into()));
    beat(&mut harness);
    let (picked, clipboard) = harness.read(|_, cx| {
        (
            second.read(cx).picked.clone(),
            second.read(cx).clipboard.clone(),
        )
    });
    assert_eq!((picked, clipboard), (None, None));
    let since = harness.core.requests().len();
    harness.update(|_, _, cx| second.update(cx, |dialog, cx| dialog.close(cx)));
    harness.drive_until_request(since, "DELETE", &path("/sign-ins/s3"));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    harness.finish();
}
