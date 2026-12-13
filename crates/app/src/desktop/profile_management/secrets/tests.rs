use super::*;
use crate::desktop::tests::{FakeCore, FakeReply};
use serde_json::json;

fn initial_secrets() -> serde_json::Value {
    json!({
        "secrets": [
            {"name": "GITHUB_TOKEN", "set": true},
            {"name": "TELEGRAM_TOKEN", "set": false}
        ]
    })
}

#[test]
fn a_refusal_because_the_service_changed_says_so_on_both_paths() {
    for error in [Error::BindingRequired, Error::BindingMismatch] {
        assert_eq!(outcome(Err(AddError::Connection(error))), CHANGED);
        assert_eq!(
            listed(Err(AddError::Connection(error))),
            List::Unavailable(CHANGED.into())
        );
    }
    assert_eq!(
        CHANGED,
        "This profile's service changed. Go back and open the profile again."
    );
}

#[gpui::test]
fn submitting_empty_secret_value_is_refused_locally_without_http_request(
    cx: &mut gpui::TestAppContext,
) {
    let server = FakeCore::start("secrets-empty");
    server.route("GET", "/api/secrets", FakeReply::ok(initial_secrets()));

    let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    section.update_in(cx, |view, window, cx| {
        view.edit(Some("TELEGRAM_TOKEN".into()), window, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    let cursor = server.request_cursor();
    cx.simulate_keystrokes("enter");
    cx.refresh().unwrap();
    cx.run_until_parked();
    section.read_with(cx, |view, _| {
        assert_eq!(view.note.as_deref(), Some("A value is one line of text."));
        assert!(view.edit.is_some());
        assert!(!view.busy);
    });
    assert_eq!(server.request_cursor(), cursor);
}

#[gpui::test]
fn adding_a_secret_sends_put_and_refreshes_list(cx: &mut gpui::TestAppContext) {
    let both_set = json!({
        "secrets": [
            {"name": "GITHUB_TOKEN", "set": true},
            {"name": "TELEGRAM_TOKEN", "set": true}
        ]
    });
    let server = FakeCore::start("secrets-add");
    server.enqueue("GET", "/api/secrets", FakeReply::ok(initial_secrets()));
    server.route("GET", "/api/secrets", FakeReply::ok(both_set));
    server.enqueue(
        "PUT",
        "/api/secrets/TELEGRAM_TOKEN",
        FakeReply::ok(json!({"name": "TELEGRAM_TOKEN", "set": true, "was_set": false})),
    );

    let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    section.update_in(cx, |view, window, cx| {
        view.edit(Some("TELEGRAM_TOKEN".into()), window, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    let cursor = server.request_cursor();
    cx.simulate_input("tg-token-123");
    cx.simulate_keystrokes("enter");
    cx.refresh().unwrap();
    cx.run_until_parked();

    let put = server.wait_for_request(cursor, "PUT", "/api/secrets/TELEGRAM_TOKEN");
    assert_eq!(
        put.header("X-Agent-Interface-Profile-ID"),
        Some(server.profile_id())
    );
    assert_eq!(put.json(), json!({"value": "tg-token-123"}));
    assert_eq!(
        put.header("X-Agent-Interface-Request-ID").map(str::len),
        Some(32)
    );

    section.read_with(cx, |view, _| {
        assert!(view.edit.is_none());
        assert!(!view.busy);
        assert!(view.applied);
        assert_eq!(view.note.as_deref(), Some("TELEGRAM_TOKEN was added."));
        assert_eq!(
            view.list,
            List::Shown(vec![
                Secret {
                    name: "GITHUB_TOKEN".into(),
                    set: true,
                    problem: None,
                },
                Secret {
                    name: "TELEGRAM_TOKEN".into(),
                    set: true,
                    problem: None,
                },
            ])
        );
    });

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        (requests[0].method.as_str(), requests[0].path.as_str()),
        ("GET", "/api/secrets")
    );
    assert_eq!(
        (requests[2].method.as_str(), requests[2].path.as_str()),
        ("GET", "/api/secrets")
    );
}

#[gpui::test]
fn refused_secret_update_surfaces_core_reason(cx: &mut gpui::TestAppContext) {
    let server = FakeCore::start("secrets-refused");
    server.route("GET", "/api/secrets", FakeReply::ok(initial_secrets()));
    server.enqueue(
        "PUT",
        "/api/secrets/GITHUB_TOKEN",
        FakeReply::refused(422, "secret_rejected", "Token format was rejected."),
    );

    let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    section.update_in(cx, |view, window, cx| {
        view.edit(Some("GITHUB_TOKEN".into()), window, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    let cursor = server.request_cursor();
    cx.simulate_input("bad-token");
    cx.simulate_keystrokes("enter");
    cx.refresh().unwrap();
    cx.run_until_parked();

    let put = server.wait_for_request(cursor, "PUT", "/api/secrets/GITHUB_TOKEN");
    assert_eq!(put.json(), json!({"value": "bad-token"}));

    section.read_with(cx, |view, _| {
        assert!(!view.busy);
        assert!(!view.applied);
        assert_eq!(view.note.as_deref(), Some("Token format was rejected."));
    });
}

#[gpui::test]
fn removing_a_secret_sends_delete_and_refreshes_list(cx: &mut gpui::TestAppContext) {
    let both_set = json!({
        "secrets": [
            {"name": "GITHUB_TOKEN", "set": true},
            {"name": "TELEGRAM_TOKEN", "set": true}
        ]
    });
    let server = FakeCore::start("secrets-remove");
    server.enqueue("GET", "/api/secrets", FakeReply::ok(both_set));
    server.route("GET", "/api/secrets", FakeReply::ok(initial_secrets()));
    server.enqueue(
        "DELETE",
        "/api/secrets/TELEGRAM_TOKEN",
        FakeReply::ok(json!({"name": "TELEGRAM_TOKEN", "set": false, "was_set": true})),
    );

    let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    let cursor = server.request_cursor();
    section.update_in(cx, |view, _, cx| {
        view.send("TELEGRAM_TOKEN".into(), None, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    let delete = server.wait_for_request(cursor, "DELETE", "/api/secrets/TELEGRAM_TOKEN");
    assert!(delete.body.is_empty());
    assert_eq!(
        delete.header("X-Agent-Interface-Request-ID").map(str::len),
        Some(32)
    );

    section.read_with(cx, |view, _| {
        assert!(!view.busy);
        assert!(view.applied);
        assert_eq!(view.note.as_deref(), Some("TELEGRAM_TOKEN was removed."));
        assert_eq!(
            view.list,
            List::Shown(vec![
                Secret {
                    name: "GITHUB_TOKEN".into(),
                    set: true,
                    problem: None,
                },
                Secret {
                    name: "TELEGRAM_TOKEN".into(),
                    set: false,
                    problem: None,
                },
            ])
        );
    });
}

#[gpui::test]
fn adding_a_new_named_secret_rejects_invalid_names_locally(cx: &mut gpui::TestAppContext) {
    let server = FakeCore::start("secrets-new");
    server.route("GET", "/api/secrets", FakeReply::ok(initial_secrets()));

    let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    section.update_in(cx, |view, window, cx| {
        view.edit(None, window, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    let cursor = server.request_cursor();
    // NameField is focused first; typing a lowercase name and pressing Enter is refused locally.
    cx.simulate_input("bad_name");
    cx.simulate_keystrokes("enter");
    cx.refresh().unwrap();
    cx.run_until_parked();
    section.read_with(cx, |view, _| {
        assert!(
            view.note
                .as_deref()
                .is_some_and(|note| note.contains("capital letters"))
        );
        assert!(view.edit.is_some());
    });
    assert_eq!(server.request_cursor(), cursor);
}

#[gpui::test]
fn refresh_requested_during_initial_load_reloads_secrets_once_connected(
    cx: &mut gpui::TestAppContext,
) {
    let refreshed = json!({
        "secrets": [
            {
                "name": "GITHUB_TOKEN",
                "set": true,
                "problem": {"code": "token_rejected", "message": "GitHub refused the token."}
            }
        ]
    });
    let server = FakeCore::start("secrets-refresh");
    server.enqueue("GET", "/api/secrets", FakeReply::ok(initial_secrets()));
    server.route("GET", "/api/secrets", FakeReply::ok(refreshed));

    // Queue refresh() while Section is still in List::Loading before pumping the executor.
    let window = cx.add_window(|_, cx| {
        let mut section = Section::new(server.profile(), cx);
        section.refresh(cx);
        section
    });
    let section = window.root(cx).unwrap();
    let cx = gpui::VisualTestContext::from_window(*window, cx).into_mut();
    cx.refresh().unwrap();
    cx.run_until_parked();

    section.read_with(cx, |view, _| {
        assert!(!view.again);
        assert_eq!(
            view.list,
            List::Shown(vec![Secret {
                name: "GITHUB_TOKEN".into(),
                set: true,
                problem: Some(service::Problem {
                    code: "token_rejected".into(),
                    message: "GitHub refused the token.".into(),
                }),
            }])
        );
    });

    assert_eq!(server.requests().len(), 2);
}

#[gpui::test]
fn failed_refresh_after_rejected_update_keeps_existing_secret_rows(cx: &mut gpui::TestAppContext) {
    let server = FakeCore::start("secrets-raw-error");
    server.enqueue("GET", "/api/secrets", FakeReply::ok(initial_secrets()));
    server.enqueue(
        "PUT",
        "/api/secrets/TELEGRAM_TOKEN",
        FakeReply::raw(502, "bad gateway"),
    );
    server.route("GET", "/api/secrets", FakeReply::raw(503, "unavailable"));

    let (section, cx) = cx.add_window_view(|_, cx| Section::new(server.profile(), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    section.update_in(cx, |view, window, cx| {
        view.edit(Some("TELEGRAM_TOKEN".into()), window, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    cx.simulate_input("tg-token");
    cx.simulate_keystrokes("enter");
    cx.refresh().unwrap();
    cx.run_until_parked();

    section.read_with(cx, |view, _| {
        assert!(!view.applied);
        assert!(view.refresh.is_some());
        assert_eq!(
            view.list,
            List::Shown(vec![
                Secret {
                    name: "GITHUB_TOKEN".into(),
                    set: true,
                    problem: None,
                },
                Secret {
                    name: "TELEGRAM_TOKEN".into(),
                    set: false,
                    problem: None,
                },
            ])
        );
    });
}
